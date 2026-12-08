//! The order the engine reports combat damage to a player in, which the client's animation
//! normalizer pairs by: CR 120.3a damage to a player causes that player to lose that much life,
//! and each source's `LifeChanged` is reported just BEFORE that source's `DamageDealt`.
//! CR 120.3a: that loss, and no other life change, names the damage's source
//! (`LifeChanged.damage_source`), which is what the client pairs them by.
//! `client/src/components/animation/__tests__/lifeAmountOnce.test.tsx` replays these sequences.
//! Also pinned here: the order of a non-combat hit aimed at its own controller, and of a toxic
//! hit whose poison result is replaced (CR 120.4c).

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{QuantityModification, ReplacementDefinition, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::replacements::ReplacementEvent;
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
    /// Amount, reported total, and the damage source the loss names.
    Life(i32, Option<i32>, Option<ObjectId>),
    /// Amount and source.
    Damage(u32, ObjectId),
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
                damage_source,
            } if *player_id == player => {
                Some(Seen::Life(*amount, new_total.total(), damage_source.0))
            }
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(damaged),
                amount,
                ..
            } if *damaged == player => Some(Seen::Damage(*amount, *source_id)),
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
            Seen::Life(-1, Some(19), Some(flying_men)),
            Seen::Damage(1, flying_men),
            Seen::Life(-2, Some(17), Some(wind_drake)),
            Seen::Damage(2, wind_drake),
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
            Seen::Damage(amount, _) => Some(*amount),
            Seen::Life(..) | Seen::Replacement { .. } | Seen::PlayerCounter { .. } => None,
        })
        .sum();
    let lost: i32 = seen
        .iter()
        .filter_map(|event| match event {
            Seen::Life(amount, ..) => Some(*amount),
            Seen::Damage(..) | Seen::Replacement { .. } | Seen::PlayerCounter { .. } => None,
        })
        .sum();
    assert_eq!((damage, lost), (12, -11));
    // CR 120.3a: each Warrior's loss names that Warrior; none names the Elf.
    let named: Vec<Option<ObjectId>> = seen
        .iter()
        .filter_map(|event| match event {
            Seen::Life(_, _, source) => Some(*source),
            Seen::Damage(..) | Seen::Replacement { .. } | Seen::PlayerCounter { .. } => None,
        })
        .collect();
    let warriors: Vec<Option<ObjectId>> = attackers[..11].iter().copied().map(Some).collect();
    assert_eq!(named, warriors);
    // CR 120.3b: the Elf's damage is a poison counter, not life loss.
    assert_eq!(runner.state().players[1].life, 9);
    assert_eq!(runner.state().players[1].poison_counters, 1);
}

/// Casts the Archangel in `angel` kicked once ({B}), aims its trigger at its own
/// controller P0, and passes until the stack settles.
fn cast_kicked_angel_at_its_controller(runner: &mut GameRunner, angel: ObjectId) -> Vec<GameEvent> {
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
    // CR 603.4: kicked once, so only the first intervening-if trigger asks for a target.
    assert_eq!(target_prompts, 1);
    assert_eq!(runner.state().objects[&angel].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    events
}

/// Both kickers' worth of mana, so both are offered.
fn angel_pool() -> Vec<ManaUnit> {
    pool(&[
        ManaType::White,
        ManaType::White,
        ManaType::White,
        ManaType::White,
        ManaType::Black,
        ManaType::Red,
    ])
}

/// Archangel of Wrath: "Kicker {B} and/or {R} (You may pay an additional {B} and/or {R} as you
/// cast this spell.)\nFlying, lifelink\nWhen this creature enters, if it was kicked, it deals 2
/// damage to any target.\nWhen this creature enters, if it was kicked twice, it deals 2 damage
/// to any target." Kicked once and aimed at its own controller, the one hit causes both the
/// CR 120.3a life loss and the CR 120.3f + CR 702.15b lifelink gain. Loss, damage, then gain is
/// the engine's report order for that hit, which `seen` asserts below.
#[test]
fn a_self_aimed_lifelink_hit_reports_loss_damage_then_gain() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let angel = scenario.add_real_card(P0, "Archangel of Wrath", Zone::Hand, db);
    scenario.with_mana_pool(P0, angel_pool());
    let mut runner = scenario.build();

    let events = cast_kicked_angel_at_its_controller(&mut runner, angel);

    assert_eq!(
        seen(&events, P0),
        vec![
            Seen::Life(-2, Some(18), Some(angel)),
            Seen::Damage(2, angel),
            Seen::Life(2, Some(20), None),
        ]
    );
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
            Seen::Life(-3, Some(17), Some(helix)),
            Seen::Damage(3, helix),
            Seen::Life(3, Some(20), None),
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
        .zip(&attackers)
        .flat_map(|(hit, &warrior)| {
            [
                Seen::Life(-1, Some(19 - hit), Some(warrior)),
                Seen::Damage(1, warrior),
            ]
        })
        .collect();
    expected.extend([
        Seen::Life(-1, Some(8), Some(skulldweller)),
        Seen::Replacement {
            source: vorinclex,
            event_type: "AddCounter".to_string(),
        },
        Seen::PlayerCounter {
            kind: PlayerCounterKind::Poison,
            delta: 2,
        },
        Seen::Damage(1, skulldweller),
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

/// Tainted Remedy: "If an opponent would gain life, that player loses that much life instead."
/// The kicked Archangel aimed at its own controller: the damage's loss names the Angel, and the
/// loss the lifelink gain became (CR 614.1a), same seat and same amount, names nothing.
#[test]
fn a_gain_turned_into_a_loss_names_no_damage_source() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let angel = scenario.add_real_card(P0, "Archangel of Wrath", Zone::Hand, db);
    let remedy = scenario.add_real_card(P1, "Tainted Remedy", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, angel_pool());
    let mut runner = scenario.build();

    let events = cast_kicked_angel_at_its_controller(&mut runner, angel);

    assert_eq!(
        seen(&events, P0),
        vec![
            Seen::Life(-2, Some(18), Some(angel)),
            Seen::Damage(2, angel),
            Seen::Replacement {
                source: remedy,
                event_type: "GainLife".to_string(),
            },
            Seen::Life(-2, Some(16), None),
        ]
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Bloodletter of Aclazotz: "Flying\nIf an opponent would lose life during your turn, they
/// lose twice that much life instead. (Damage causes loss of life.)" A doubled loss is still
/// its hit's (CR 614.1a), and Child of Night's separate lifelink gain (CR 120.3f) leaves the
/// loss-only `damage_source` field unset.
#[test]
fn a_doubled_loss_keeps_its_damage_source_and_lifelink_stays_unnamed() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let child = scenario
        .add_creature(P0, "Child of Night", 2, 1)
        .from_oracle_text_with_keywords(&["Lifelink"], "Lifelink")
        .id();
    let flying_men = scenario
        .add_creature_from_oracle(P0, "Flying Men", 1, 1, FLYING)
        .id();
    scenario.add_real_card(P0, "Bloodletter of Aclazotz", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &[child, flying_men]);

    let changes_and_hits = |player| -> Vec<Seen> {
        seen(&events, player)
            .into_iter()
            .filter(|event| !matches!(event, Seen::Replacement { .. }))
            .collect()
    };
    assert_eq!(
        changes_and_hits(P1),
        vec![
            Seen::Life(-4, Some(16), Some(child)),
            Seen::Damage(2, child),
            Seen::Life(-2, Some(14), Some(flying_men)),
            Seen::Damage(1, flying_men),
        ]
    );
    assert_eq!(changes_and_hits(P0), vec![Seen::Life(2, Some(22), None)]);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Orcish Artillery: "{T}: This creature deals 2 damage to any target and 3 damage to you."
/// Aimed at its controller: two hits of one source on one seat, each loss before its own hit.
#[test]
fn two_hits_of_one_source_on_one_seat_each_report_their_loss_first() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let artillery = scenario.add_real_card(P0, "Orcish Artillery", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let outcome = runner.activate(artillery, 0).target_player(P0).resolve();

    assert_eq!(
        seen(outcome.events(), P0),
        vec![
            Seen::Life(-2, Some(18), Some(artillery)),
            Seen::Damage(2, artillery),
            Seen::Life(-3, Some(15), Some(artillery)),
            Seen::Damage(3, artillery),
        ]
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Flame Rift: "Flame Rift deals 4 damage to each player." In Two-Headed Giant one source hits
/// four seats and each team's total is shared (CR 810.9): every seat's loss names the Rift and
/// reports the team's total after it.
#[test]
fn one_source_hitting_four_seats_names_itself_on_every_loss() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let rift = scenario.add_real_card(P0, "Flame Rift", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&[ManaType::Red, ManaType::Colorless]));
    let mut runner = scenario.build();

    let outcome = runner.cast(rift).resolve();

    for seat in 0..4 {
        let seat = PlayerId(seat);
        let own: Vec<Seen> = seen(outcome.events(), seat);
        let [Seen::Life(-4, Some(total), Some(source)), Seen::Damage(4, hit)] = own[..] else {
            panic!("{seat:?}: expected one loss then its hit, got {own:?}");
        };
        assert_eq!((source, hit), (rift, rift), "{seat:?}");
        assert!([26, 22].contains(&total), "{seat:?} reported {total}");
    }
    let mut totals: Vec<i32> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged { new_total, .. } => new_total.total(),
            _ => None,
        })
        .collect();
    totals.sort_unstable();
    assert_eq!(totals, [22, 22, 26, 26]);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn find_key<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    match value {
        serde_json::Value::Object(fields) => fields
            .get(key)
            .filter(|found| !found.is_null())
            .or_else(|| fields.values().find_map(|inner| find_key(inner, key))),
        serde_json::Value::Array(items) => items.iter().find_map(|inner| find_key(inner, key)),
        _ => None,
    }
}

/// CR 616.1: a hit's loss parked on a replacement-order choice still names its source after a
/// save, a reload and the answer. "Life-Loss Modifiers" is not a card: no printed card carries
/// two life-loss replacements that must be ordered (the nearest is Bloodletter of Aclazotz).
#[test]
fn a_parked_damage_loss_keeps_its_source_through_save_reload_and_answer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    scenario
        .add_creature(P1, "Life-Loss Modifiers", 0, 1)
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::DOUBLE)
                .description("Double".to_string()),
        )
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::Plus { value: 1 })
                .description("Plus one".to_string()),
        );
    let mut runner = scenario.build();

    let mut before = attack_unblocked(&mut runner, &[attacker]);
    // The modifiers' own body could block: decline, then deal the damage.
    before.extend(
        runner
            .declare_blockers(&[])
            .expect("no block is legal")
            .events,
    );
    before.extend(runner.combat_damage().events().to_vec());

    let WaitingFor::ReplacementChoice { player, .. } = &runner.state().waiting_for else {
        panic!(
            "the two loss replacements must be ordered, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(seen(&before, P1), vec![]);

    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let pending = find_key(&saved, "pending_replacement").expect("the choice is saved");
    let loss = find_key(pending, "LifeLoss").expect("the parked event is the loss");
    assert_eq!(loss["damage_source"], serde_json::json!(attacker));

    let restored: PersistedGameState = serde_json::from_value(saved).unwrap();
    let mut runner = GameRunner::from_state(restored.into_game_state().unwrap());
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!(
            "the reload must keep the choice open, got {:?}",
            runner.state().waiting_for
        );
    };
    let double = candidates
        .iter()
        .position(|candidate| candidate.description == "Double")
        .unwrap_or_else(|| panic!("doubling is offered: {candidates:?}"));
    let events = runner
        .act(GameAction::ChooseReplacement { index: double })
        .expect("P1 applies the doubling first")
        .events;

    let results: Vec<Seen> = seen(&events, P1)
        .into_iter()
        .filter(|event| !matches!(event, Seen::Replacement { .. }))
        .collect();
    assert_eq!(
        results,
        vec![
            Seen::Life(-5, Some(15), Some(attacker)),
            Seen::Damage(2, attacker),
        ]
    );
    assert_eq!(runner.state().players[1].life, 15);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
