//! The order the engine reports combat damage to a player in, which the client's animation
//! normalizer pairs by: CR 120.3a damage to a player causes that player to lose that much life,
//! and each source's `LifeChanged` is reported just BEFORE that source's `DamageDealt`.
//! CR 120.3a: that loss names the damage's source (`LifeChanged.damage_source`), and so does the
//! lifelink gain the same damage causes (CR 120.3f + CR 702.15b), on a change with `amount > 0`;
//! the client pairs both by it. A life change that is not the result of damage names nothing.
//! `client/src/components/animation/__tests__/lifeAmountOnce.test.tsx` replays these sequences,
//! and `client/src/animation/__tests__/lifelinkEngineStreams.test.ts` replays the lifelink ones
//! asserted below by hand-written copies: change those fixtures when an order asserted here
//! changes.
//! Also pinned here: the order of a non-combat hit aimed at its own controller, and of a toxic
//! hit whose poison result is replaced (CR 120.4c), and, for every lifelink path, that the gain
//! is reported after every hit of its source.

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
    /// Amount, reported total, and the damage source the change names: the source whose damage
    /// a loss is the result of, or, for a lifelink gain, the source that dealt the damage.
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
                ..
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
    cast_kicked_angel_at(runner, angel, TargetRef::Player(P0))
}

/// Casts the Archangel in `angel` kicked once ({B}), aims its trigger at `target`, and passes
/// until the stack settles.
fn cast_kicked_angel_at(
    runner: &mut GameRunner,
    angel: ObjectId,
    target: TargetRef,
) -> Vec<GameEvent> {
    cast_kicked_angel_ordering(runner, angel, target, None).0
}

/// As [`cast_kicked_angel_at`], also answering every CR 616.1 replacement ordering prompt that
/// opens by applying the replacement of the card named `first_source` first (the only remaining
/// one on a repeat). Returns every event, and the events of the actions that answered a prompt.
/// With `None`, a prompt is unexpected and fails the test.
fn cast_kicked_angel_ordering(
    runner: &mut GameRunner,
    angel: ObjectId,
    target: TargetRef,
    first_source: Option<&str>,
) -> (Vec<GameEvent>, Vec<GameEvent>) {
    // The events of the actions that answered an ordering prompt, apart from the rest.
    let mut answer_events = Vec::new();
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
                    target: Some(target.clone()),
                }
            }
            WaitingFor::ReplacementChoice { candidates, .. } if first_source.is_some() => {
                let index = candidates
                    .iter()
                    .position(|candidate| Some(candidate.source_name.as_str()) == first_source)
                    .unwrap_or(0);
                GameAction::ChooseReplacement { index }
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
        let answers_prompt = matches!(action, GameAction::ChooseReplacement { .. });
        let result = runner.act(action).expect("legal answer").events;
        if answers_prompt {
            answer_events.extend(result.iter().cloned());
        }
        events.extend(result);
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
    (events, answer_events)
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
/// CR 120.3a life loss and the CR 120.3f + CR 702.15b lifelink gain, and both name the Angel.
/// Loss, damage, then gain is the engine's report order for that hit, which `seen` asserts
/// below.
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
            Seen::Life(2, Some(20), Some(angel)),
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
/// its hit's (CR 614.1a), and Child of Night's separate lifelink gain (CR 120.3f) is the damage
/// dealt, 2, not the doubled loss, 4, and names Child of Night.
#[test]
fn a_doubled_loss_keeps_its_damage_source_and_lifelink_names_its_source() {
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
    assert_eq!(
        changes_and_hits(P0),
        vec![Seen::Life(2, Some(22), Some(child))]
    );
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

const P2: PlayerId = PlayerId(2);

/// Daybreak Chaplain, verbatim Oracle text.
const CHAPLAIN: &str = "Lifelink (Damage dealt by this creature also causes you to gain that much \
                        life.)";

/// A life gain: its index in the event list, the gaining player, the amount, and the source the
/// change names. `DamageResultSource` equality is transparent, so the source is read by `.0`
/// (here, in `gain_indices`), never by comparing events.
type Gain = (usize, PlayerId, i32, Option<ObjectId>);

/// Every life gain in `events`, in order.
fn gain_indices(events: &[GameEvent]) -> Vec<Gain> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                damage_source,
                ..
            } if *amount > 0 => Some((index, *player_id, *amount, damage_source.0)),
            _ => None,
        })
        .collect()
}

/// The index of the last `DamageDealt` that `source` dealt, to anyone.
fn last_hit_index(events: &[GameEvent], source: ObjectId) -> Option<usize> {
    events.iter().rposition(
        |event| matches!(event, GameEvent::DamageDealt { source_id, .. } if *source_id == source),
    )
}

/// The index of the per-player combat damage aggregate for `player`.
fn aggregate_index(events: &[GameEvent], player: PlayerId) -> Option<usize> {
    events.iter().position(|event| {
        matches!(event, GameEvent::CombatDamageDealtToPlayer { player_id, .. } if *player_id == player)
    })
}

/// A compact view of the life changes, hits and aggregates in `events`, for failure messages.
fn shape(events: &[GameEvent]) -> Vec<String> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                damage_source,
                ..
            } => Some(format!(
                "{index}: Life(P{}, {amount}, names {:?})",
                player_id.0, damage_source.0
            )),
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some(format!(
                "{index}: Damage({source_id:?} -> {target:?}, {amount})"
            )),
            GameEvent::CombatDamageDealtToPlayer { player_id, .. } => Some(format!(
                "{index}: CombatDamageDealtToPlayer(P{})",
                player_id.0
            )),
            _ => None,
        })
        .collect()
}

/// CR 120.3f + CR 702.15b: the gain is the result of its source's damage, so it names that
/// source; CR 702.15e makes each lifelink source's gain a separate event. Observed engine
/// behavior on the paths measured here: the gain is reported after EVERY hit of that source
/// in the action. A gain settled inline before its hit is possible in principle; the client
/// then falls back to merging it as it always did.
fn assert_gain_follows_its_hits(events: &[GameEvent], gain: &Gain) {
    let source = gain
        .3
        .unwrap_or_else(|| panic!("the lifelink gain names its source: {:#?}", shape(events)));
    let hit = last_hit_index(events, source)
        .unwrap_or_else(|| panic!("{source:?} dealt damage: {:#?}", shape(events)));
    assert!(
        gain.0 > hit,
        "the gain of {source:?} came before its last hit: {:#?}",
        shape(events)
    );
}

fn child_of_night(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Child of Night", 2, 1)
        .from_oracle_text_with_keywords(&["Lifelink"], "Lifelink")
        .id()
}

/// Declares `attacks` (attacker, defending player) and, when `blocks` is not empty, the blocks
/// (blocker, attacker), and returns every event of those actions. Combat damage is not dealt yet.
fn declare_attack_and_blocks(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, PlayerId)],
    blocks: &[(ObjectId, ObjectId)],
) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let declared: Vec<_> = attacks
        .iter()
        .map(|&(id, defender)| (id, AttackTarget::Player(defender)))
        .collect();
    let mut events = runner
        .declare_attackers(&declared)
        .expect("attack is legal")
        .events;
    if !blocks.is_empty() {
        for _ in 0..8 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            ) {
                break;
            }
            events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the blockers")
                    .events,
            );
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareBlockers { .. }
            ),
            "the blockers are asked for: {:?}",
            runner.state().waiting_for
        );
        events.extend(
            runner
                .declare_blockers(blocks)
                .expect("the blocks are legal")
                .events,
        );
    }
    events
}

/// Declares `attacks` and `blocks` (see `declare_attack_and_blocks`), then plays combat damage
/// out and returns every event of the action.
fn attack_and_block(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, PlayerId)],
    blocks: &[(ObjectId, ObjectId)],
) -> Vec<GameEvent> {
    let mut events = declare_attack_and_blocks(runner, attacks, blocks);
    events.extend(runner.combat_damage().events().to_vec());
    events
}

/// One entry of the damage and life stream: a hit (source, recipient, amount) or a life change
/// (player, amount, the damage source it names).
#[derive(Debug, PartialEq)]
enum Beat {
    Hit(ObjectId, TargetRef, u32),
    Life(PlayerId, i32, Option<ObjectId>),
}

/// Every `DamageDealt` and `LifeChanged` in `events`, in the order the engine reported them.
fn beats(events: &[GameEvent]) -> Vec<Beat> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some(Beat::Hit(*source_id, target.clone(), *amount)),
            GameEvent::LifeChanged {
                player_id,
                amount,
                damage_source,
                ..
            } => Some(Beat::Life(*player_id, *amount, damage_source.0)),
            _ => None,
        })
        .collect()
}

/// Child of Night: "Lifelink". Daybreak Chaplain: "Lifelink (Damage dealt by this creature also
/// causes you to gain that much life.)" CR 702.15e: sources with lifelink that deal damage at the
/// same time cause separate life gain events, so each source gets its own gain, naming it,
/// reported after that source's hit and before the player's combat damage aggregate (the order the engine reports, not a rule).
#[test]
fn two_lifelink_attackers_cause_two_gains_each_naming_its_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let child = child_of_night(&mut scenario, P0);
    let chaplain = scenario
        .add_creature(P0, "Daybreak Chaplain", 1, 3)
        .from_oracle_text_with_keywords(&["Lifelink"], CHAPLAIN)
        .id();
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &[child, chaplain]);

    let mut gains = gain_indices(&events);
    gains.sort_by_key(|&(_, _, amount, _)| amount);
    let named: Vec<_> = gains
        .iter()
        .map(|&(_, player, amount, source)| (player, amount, source))
        .collect();
    assert_eq!(
        named,
        vec![(P0, 1, Some(chaplain)), (P0, 2, Some(child))],
        "{:#?}",
        shape(&events)
    );
    let aggregate = aggregate_index(&events, P1).expect("P1's damage aggregate is reported");
    for gain in &gains {
        assert_gain_follows_its_hits(&events, gain);
        assert!(
            gain.0 < aggregate,
            "the gain follows its hit and precedes the aggregate: {:#?}",
            shape(&events)
        );
    }
    assert_eq!((runner.life(P0), runner.life(P1)), (23, 17));
}

/// Four seats: P0's Grizzly Bears attacks P1 and is blocked by P1's Daybreak Chaplain, and P0's
/// Child of Night attacks P2 unblocked. Each lifelink gain's `player_id` is its source's
/// controller and it names its own source; no other seat gains.
#[test]
fn four_seats_each_name_the_gain_of_their_own_lifelinker() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let child = child_of_night(&mut scenario, P0);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let chaplain = scenario
        .add_creature(P1, "Daybreak Chaplain", 1, 3)
        .from_oracle_text_with_keywords(&["Lifelink"], CHAPLAIN)
        .id();
    let mut runner = scenario.build();

    let events = attack_and_block(
        &mut runner,
        &[(bears, P1), (child, P2)],
        &[(chaplain, bears)],
    );

    let mut gains = gain_indices(&events);
    gains.sort_by_key(|&(_, player, _, _)| player.0);
    let named: Vec<_> = gains
        .iter()
        .map(|&(_, player, amount, source)| (player, amount, source))
        .collect();
    assert_eq!(
        named,
        vec![(P0, 2, Some(child)), (P1, 1, Some(chaplain))],
        "{:#?}",
        shape(&events)
    );
    for gain in &gains {
        assert_gain_follows_its_hits(&events, gain);
    }
    assert_eq!(
        (
            runner.life(P0),
            runner.life(P1),
            runner.life(P2),
            runner.life(PlayerId(3))
        ),
        (22, 21, 18, 20)
    );
}

/// Two-Headed Giant, P0 and its teammate P1 against P2 and P3: Vampire Nighthawk ("Flying\n
/// Deathtouch (Any amount of damage this deals to a creature is enough to destroy it.)\n
/// Lifelink (Damage dealt by this creature also causes you to gain that much life.)") is P1's.
/// Its controller P1 gains (CR 120.3f), the change names the Nighthawk, and the displayed total
/// is the team's shared pool (CR 810.9a); the gain is not P0's.
#[test]
fn a_teammates_lifelink_gain_names_its_source_and_reports_the_team_total() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let nighthawk = scenario.add_real_card(P1, "Vampire Nighthawk", Zone::Battlefield, db);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    let declared = [(nighthawk, AttackTarget::Player(P2))];
    let mut events = runner
        .declare_attackers(&declared)
        .expect("the teammate's creature may attack on the shared turn")
        .events;
    events.extend(runner.combat_damage().events().to_vec());

    let gains = gain_indices(&events);
    assert_eq!(gains.len(), 1, "{:#?}", shape(&events));
    let (_, gainer, amount, source) = gains[0];
    assert_eq!(
        (gainer, amount, source),
        (P1, 2, Some(nighthawk)),
        "{:#?}",
        shape(&events)
    );
    assert_gain_follows_its_hits(&events, &gains[0]);
    let GameEvent::LifeChanged { new_total, .. } = &events[gains[0].0] else {
        panic!("gain_indices returned a LifeChanged index");
    };
    assert_eq!(
        new_total.total(),
        Some(32),
        "CR 810.9a: the team's shared pool, 30 + 2"
    );
}

/// Vampire Nighthawk blocked by Flying Men ("Flying"): CR 120.3f, damage dealt to a creature
/// causes the gain too. Deathtouch does not shrink the damage dealt: the gain is 2.
#[test]
fn a_blocked_lifelinker_names_itself_on_the_gain_for_damage_to_a_creature() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nighthawk = scenario.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
    let blocker = scenario
        .add_creature_from_oracle(P1, "Flying Men", 1, 1, FLYING)
        .id();
    let mut runner = scenario.build();

    let events = attack_and_block(&mut runner, &[(nighthawk, P1)], &[(blocker, nighthawk)]);

    let gains = gain_indices(&events);
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 2, Some(nighthawk))],
        "{:#?}",
        shape(&events)
    );
    assert_gain_follows_its_hits(&events, &gains[0]);
    assert_eq!(runner.life(P1), 20, "the blocker took the damage, not P1");
}

/// Flensermite: "Infect (This creature deals damage to creatures in the form of -1/-1 counters
/// and to players in the form of poison counters.)\nLifelink (Damage dealt by this creature also
/// causes you to gain that much life.)" CR 120.3b + CR 120.3f: the hit is poison, not life loss,
/// and it still causes the gain, which names the Flensermite.
#[test]
fn an_infect_lifelinker_names_its_gain_and_causes_no_life_loss() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let flensermite = scenario.add_real_card(P0, "Flensermite", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &[flensermite]);

    let gains = gain_indices(&events);
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 1, Some(flensermite))],
        "{:#?}",
        shape(&events)
    );
    assert_gain_follows_its_hits(&events, &gains[0]);
    assert!(
        seen(&events, P1)
            .iter()
            .all(|event| !matches!(event, Seen::Life(..))),
        "infect damage to a player is not life loss: {:#?}",
        shape(&events)
    );
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.state().players[1].poison_counters, 1);
}

/// Boon Reflection: "If you would gain life, you gain twice that much life instead." Child of
/// Night's hit deals 2, so the gain is replaced to 4 (CR 614.1a) and still names Child of Night.
#[test]
fn a_doubled_lifelink_gain_still_names_its_source() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let child = child_of_night(&mut scenario, P0);
    scenario.add_real_card(P0, "Boon Reflection", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &[child]);

    let gains = gain_indices(&events);
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 4, Some(child))],
        "{:#?}",
        shape(&events)
    );
    assert_gain_follows_its_hits(&events, &gains[0]);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ReplacementApplied { event_type, .. } if event_type == "GainLife"
        )),
        "reach guard: the doubling applied"
    );
    assert_eq!(runner.life(P0), 24);
}

/// Heron of Hope: "Flying\nIf you would gain life, you gain that much life plus 1 instead.\n{1}{W}:
/// This creature gains lifelink until end of turn." Child of Night's 2 becomes 3 and the gain still
/// names Child of Night.
#[test]
fn an_increased_lifelink_gain_still_names_its_source() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let child = child_of_night(&mut scenario, P0);
    scenario.add_real_card(P0, "Heron of Hope", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &[child]);

    let gains = gain_indices(&events);
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 3, Some(child))],
        "{:#?}",
        shape(&events)
    );
    assert_gain_follows_its_hits(&events, &gains[0]);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ReplacementApplied { event_type, .. } if event_type == "GainLife"
        )),
        "reach guard: the increase applied"
    );
    assert_eq!(runner.life(P0), 23);
}

/// Archangel of Wrath kicked once, its trigger aimed at an opposing Grizzly Bears (a vanilla 2/2
/// body): the damage dealt to a creature causes the gain (CR 120.3f), which names the Angel and
/// is reported after the Angel's hit.
#[test]
fn a_noncombat_lifelink_hit_at_a_creature_names_its_source() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let angel = scenario.add_real_card(P0, "Archangel of Wrath", Zone::Hand, db);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.with_mana_pool(P0, angel_pool());
    let mut runner = scenario.build();

    let events = cast_kicked_angel_at(&mut runner, angel, TargetRef::Object(bears));

    let gains = gain_indices(&events);
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 2, Some(angel))],
        "{:#?}",
        shape(&events)
    );
    assert_gain_follows_its_hits(&events, &gains[0]);
    assert_eq!(runner.life(P0), 22);
}

/// Prey Upon: "Target creature you control fights target creature you don't control. (Each deals
/// damage equal to its power to the other.)" P0's Vampire Nighthawk fights P1's Grizzly Bears.
/// CR 701.14a + CR 120.3f: the Nighthawk deals the damage, so the gain names the Nighthawk (the
/// creature with lifelink), not Prey Upon, and follows the Nighthawk's hit.
#[test]
fn a_fighting_lifelinker_names_itself_not_the_fight_spell() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nighthawk = scenario.add_real_card(P0, "Vampire Nighthawk", Zone::Battlefield, db);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let prey = scenario.add_real_card(P0, "Prey Upon", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&[ManaType::Green]));
    let mut runner = scenario.build();

    let outcome = runner
        .cast(prey)
        .target_objects(&[nighthawk, bears])
        .resolve();
    let events = outcome.events();

    let gains = gain_indices(events);
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 2, Some(nighthawk))],
        "{:#?}",
        shape(events)
    );
    assert!(last_hit_index(events, nighthawk).is_some(), "reach guard");
    assert_gain_follows_its_hits(events, &gains[0]);
    assert_eq!(runner.life(P0), 22);
}

/// CR 616.1: Boon Reflection ("If you would gain life, you gain twice that much life instead.")
/// and Heron of Hope ("If you would gain life, you gain that much life plus 1 instead.") do not
/// commute, so the Angel's lifelink gain parks on an ordering prompt. Boon Reflection first:
/// 2 doubled to 4, plus 1 is 5. The gain that settles after the answer still names the Angel,
/// and is applied once.
#[test]
fn a_parked_noncombat_lifelink_gain_names_its_source_after_the_answer() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let angel = scenario.add_real_card(P0, "Archangel of Wrath", Zone::Hand, db);
    scenario.add_real_card(P0, "Boon Reflection", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Heron of Hope", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, angel_pool());
    let mut runner = scenario.build();

    let (events, answer_events) = cast_kicked_angel_ordering(
        &mut runner,
        angel,
        TargetRef::Player(P0),
        Some("Boon Reflection"),
    );

    // Reach guard: the gain parked on a choice, and the action that answered it reports the
    // gain. The Angel's hit was dealt, and reported, before the choice, so the answering action
    // does not report it again.
    let answered_gains = gain_indices(&answer_events);
    assert_eq!(
        answered_gains
            .iter()
            .map(|g| (g.1, g.2, g.3))
            .collect::<Vec<_>>(),
        vec![(P0, 5, Some(angel))],
        "{:#?}",
        shape(&answer_events)
    );
    assert_eq!(
        last_hit_index(&answer_events, angel),
        None,
        "{:#?}",
        shape(&answer_events)
    );
    let gains = gain_indices(&events);
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 5, Some(angel))],
        "{:#?}",
        shape(&events)
    );
    assert_gain_follows_its_hits(&events, &gains[0]);
    assert_eq!(runner.life(P0), 23, "-2 once, +5 once");
}

/// Healing Salve: "Choose one —\n• Target player gains 3 life.\n• Prevent the next 3 damage that
/// would be dealt to any target this turn." The gain is not the result of any damage, so it
/// names no source.
#[test]
fn a_life_gain_that_is_not_damage_caused_names_no_source() {
    let db = shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let salve = scenario.add_real_card(P0, "Healing Salve", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&[ManaType::White]));
    let mut runner = scenario.build();

    let outcome = runner.cast(salve).modes(&[0]).target_player(P0).resolve();

    let gains = gain_indices(outcome.events());
    assert_eq!(
        gains.iter().map(|g| (g.1, g.2, g.3)).collect::<Vec<_>>(),
        vec![(P0, 3, None)],
        "{:#?}",
        shape(outcome.events())
    );
    assert_eq!(runner.life(P0), 23);
}

/// Moldering Karok (3/3), verbatim Oracle text: "Trample, lifelink".
/// CR 702.19b: its controller first assigns lethal damage (2) to the blocking Grizzly Bears
/// (2/2) and the rest (1) to the defending player, through the real assignment prompt.
/// CR 702.15b + CR 120.3f: the one lifelink gain is the total (3), names Karok, and is reported
/// after the last hit. CR 120.3a: P1's loss names Karok and is reported just before the hit
/// that causes it.
#[test]
fn a_trampling_lifelinker_names_itself_on_the_one_gain_after_both_hits() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let karok = scenario
        .add_creature(P0, "Moldering Karok", 3, 3)
        .from_oracle_text_with_keywords(&["Trample", "Lifelink"], "Trample, lifelink")
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    let mut events = declare_attack_and_blocks(&mut runner, &[(karok, P1)], &[(bears, karok)]);
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::AssignCombatDamage { .. }
        ) {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority toward the damage assignment")
                .events,
        );
    }
    // CR 702.19b: the trampling attacker's controller is asked how to divide its 3 damage.
    let WaitingFor::AssignCombatDamage {
        player,
        attacker_id,
        total_damage,
        ref blockers,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "the assignment prompt is asked for: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        (player, attacker_id, total_damage, blockers.len()),
        (P0, karok, 3, 1)
    );
    assert_eq!(blockers[0].blocker_id, bears);
    events.extend(
        runner
            .act(GameAction::AssignCombatDamage {
                mode: Default::default(),
                assignments: vec![(bears, 2)],
                trample_damage: 1,
                controller_damage: 0,
            })
            .expect("lethal to the blocker and the rest to the player is a legal assignment")
            .events,
    );
    events.extend(runner.combat_damage().events().to_vec());

    assert_eq!(
        beats(&events),
        vec![
            // The blocker's hit on Karok (P0's creature) is reported first, as in the
            // two-gain test below; then Karok's two hits and its one gain.
            Beat::Hit(bears, TargetRef::Object(karok), 2),
            Beat::Hit(karok, TargetRef::Object(bears), 2),
            Beat::Life(P1, -1, Some(karok)),
            Beat::Hit(karok, TargetRef::Player(P1), 1),
            Beat::Life(P0, 3, Some(karok)),
        ],
        "{:#?}",
        shape(&events)
    );
    assert_eq!((runner.life(P0), runner.life(P1)), (23, 19));
}

/// The board the client's two-gain regression replays. P0 attacks P1 with Child of Night (2/1,
/// lifelink) and Grizzly Bears (2/2). P1 blocks Child of Night with an earlier-created Grizzly
/// Bears and the other Grizzly Bears with Daybreak Chaplain (1/3, lifelink). Nothing reaches a
/// player. CR 702.15e: each lifelink source's gain is a separate event; CR 510.2: the hits are
/// simultaneous, so the order is the engine's report, not a rule. Observed: the hits on P0's
/// creatures (the blockers', by ascending ObjectId) come first, then the hits
/// on P1's creatures; each gain follows every hit, in the order its source's first lifelink hit
/// was reported, so Chaplain's gain (P1, +1) precedes Child of Night's (P0, +2).
#[test]
fn two_lifelink_gains_in_a_blocked_combat_follow_all_hits_in_the_reported_order() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let child = child_of_night(&mut scenario, P0);
    let attacking_bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let blocking_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let chaplain = scenario
        .add_creature(P1, "Daybreak Chaplain", 1, 3)
        .from_oracle_text_with_keywords(&["Lifelink"], CHAPLAIN)
        .id();
    let mut runner = scenario.build();

    let events = attack_and_block(
        &mut runner,
        &[(child, P1), (attacking_bears, P1)],
        &[(blocking_bears, child), (chaplain, attacking_bears)],
    );

    assert_eq!(
        beats(&events),
        vec![
            Beat::Hit(blocking_bears, TargetRef::Object(child), 2),
            Beat::Hit(chaplain, TargetRef::Object(attacking_bears), 1),
            Beat::Hit(child, TargetRef::Object(blocking_bears), 2),
            Beat::Hit(attacking_bears, TargetRef::Object(chaplain), 2),
            Beat::Life(P1, 1, Some(chaplain)),
            Beat::Life(P0, 2, Some(child)),
        ],
        "{:#?}",
        shape(&events)
    );
    assert_eq!((runner.life(P0), runner.life(P1)), (22, 21));
}
