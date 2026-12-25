//! `DamagePrevented.hits` / `is_combat`: the display-only account of who would
//! have dealt the damage a prevention stopped (CR 615.13), through the real
//! combat and resolution pipelines.

use std::collections::BTreeMap;

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::morph::manifest_card;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::{FaceDownProfile, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::display_only::rules_projection;
use engine::types::events::{GameEvent, PreventedHit};
use engine::types::game_state::{
    CombatDamageAssignmentMode, DamageKind, ReplacementCandidateSummary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{prevent_point_action, restore, save, shared_card_db};

// Verbatim Oracle text from data/mtgjson/AtomicCards.json.
const FOG: &str = "Prevent all combat damage that would be dealt this turn.";
const MENDING_HANDS: &str =
    "Prevent the next 4 damage that would be dealt to any target this turn.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SAFE_PASSAGE: &str =
    "Prevent all damage that would be dealt to you and creatures you control this turn.";
const COMEUPPANCE: &str =
    "Prevent all damage that would be dealt to you and planeswalkers you control this turn by sources you don't control. If damage from a creature source is prevented this way, Comeuppance deals that much damage to that creature. If damage from a noncreature source is prevented this way, Comeuppance deals that much damage to the source's controller.";

/// One source's share: source, amount, kind, and how many of its hits the shield ended.
type Share = (ObjectId, u32, Option<DamageKind>, Option<u32>);

/// One prevention event, flattened: recipient, amount, shares sorted by source, and the
/// combat flag. Read field by field, because display-only values always compare equal.
type Prevented = (TargetRef, u32, Vec<Share>, Option<bool>);

const COMBAT: Option<DamageKind> = Some(DamageKind::Combat);
const NONCOMBAT: Option<DamageKind> = Some(DamageKind::Noncombat);

/// A share whose hit the shield brought to 0.
fn ended(source: ObjectId, amount: u32, kind: Option<DamageKind>) -> Share {
    (source, amount, kind, Some(1))
}

/// A share whose hit went on after the shield.
fn partial(source: ObjectId, amount: u32, kind: Option<DamageKind>) -> Share {
    (source, amount, kind, Some(0))
}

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
                    .map(
                        |PreventedHit {
                             source_id,
                             amount,
                             kind,
                             ended,
                         }| (*source_id, *amount, *kind, *ended),
                    )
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

/// What one action brought.
struct Response {
    /// The combat P1's client showed before the action.
    combat: serde_json::Value,
    events: Vec<GameEvent>,
    /// `events` as P1 received them.
    seen: Vec<GameEvent>,
}

fn respond(runner: &mut GameRunner, action: GameAction) -> Response {
    let shown = filter_state_for_viewer(runner.state(), P1);
    let combat = serde_json::to_value(&shown.combat).expect("combat serializes");
    let events = runner.act(action).expect("legal action").events;
    let seen = filter_events_for_viewer(&events, runner.state(), P1);
    Response {
        combat,
        events,
        seen,
    }
}

/// [`fight_answering`] for boards whose replacement choices don't matter, as one list.
fn fight(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    blocks: &[(ObjectId, ObjectId)],
) -> Vec<GameEvent> {
    fight_answering(runner, attackers, blocks, |_| {
        GameAction::ChooseReplacement { index: 0 }
    })
    .into_iter()
    .flat_map(|response| response.events)
    .collect()
}

/// Attack with `attackers` into P1, block as given, and play out combat,
/// returning every response from the attack declaration on. Where CR 510.1c lets
/// the attacker's controller choose the division, this driver assigns lethal
/// damage to each blocker when it can and the rest to P1; otherwise it chooses an
/// even split, with the remainder on the last blocker.
/// `answer` answers each replacement choice.
fn fight_answering(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    blocks: &[(ObjectId, ObjectId)],
    mut answer: impl FnMut(&mut GameRunner) -> GameAction,
) -> Vec<Response> {
    runner.advance_to_combat();
    let attacks = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    let mut responses = vec![respond(
        runner,
        GameAction::DeclareAttackers {
            attacks,
            bands: vec![],
        },
    )];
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
                let mut assignments: Vec<_> = blockers
                    .iter()
                    .map(|slot| (slot.blocker_id, slot.lethal_minimum))
                    .collect();
                let mut lethal: u32 = assignments.iter().map(|(_, damage)| damage).sum();
                if lethal > *total_damage {
                    let count = assignments.len() as u32;
                    for (_, damage) in &mut assignments {
                        *damage = total_damage / count;
                    }
                    assignments.last_mut().unwrap().1 += total_damage % count;
                    lethal = *total_damage;
                }
                GameAction::AssignCombatDamage {
                    mode: CombatDamageAssignmentMode::Normal,
                    assignments,
                    trample_damage: total_damage - lethal,
                    controller_damage: 0,
                }
            }
            WaitingFor::ReplacementChoice { .. } => answer(runner),
            other => panic!("unexpected prompt in combat: {other:?}"),
        };
        responses.push(respond(runner, action));
    }
    assert!(
        matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ),
        "combat must finish"
    );
    responses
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
    let mut open_shares = vec![ended(open, 2, COMBAT), ended(other_open, 3, COMBAT)];
    open_shares.sort();
    assert_eq!(
        got,
        vec![
            (
                TargetRef::Object(blocked),
                1,
                vec![ended(blocker, 1, COMBAT)],
                Some(true)
            ),
            (
                TargetRef::Object(blocker),
                4,
                vec![ended(blocked, 4, COMBAT)],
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
    let expected: Vec<Share> = powers
        .map(|power| {
            let id = scenario.add_creature(P0, "Attacker", power, 1).id();
            ended(id, power as u32, COMBAT)
        })
        .collect();
    let fog = scenario
        .add_spell_to_hand_from_oracle(P0, "Fog", true, FOG)
        .id();
    let mut runner = scenario.build();
    runner.cast(fog).resolve();
    let attackers: Vec<_> = expected.iter().rev().map(|share| share.0).collect();

    let events = fight(&mut runner, &attackers, &[]);

    let listed: Vec<Vec<Share>> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented { amount, hits, .. } => {
                assert_eq!(*amount, expected.iter().map(|share| share.1).sum::<u32>());
                Some(
                    hits.get()
                        .iter()
                        .map(|h| (h.source_id, h.amount, h.kind, h.ended))
                        .collect(),
                )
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
        vec![(
            TargetRef::Player(P1),
            4,
            vec![partial(attacker, 4, COMBAT)],
            Some(true)
        )]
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
    for (source, share, kind, ended) in shares {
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
        assert_eq!(
            (*kind, *ended),
            (COMBAT, Some(u32::from(dealt == 0))),
            "attacker {source:?}"
        );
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
            vec![ended(attacker, 2, COMBAT)],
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
            (
                TargetRef::Player(P1),
                4,
                vec![partial(attacker, 4, COMBAT)],
                Some(true)
            ),
            (
                TargetRef::Player(P1),
                4,
                vec![partial(attacker, 4, COMBAT)],
                Some(true)
            ),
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
            step(1, vec![ended(striker, 1, COMBAT)]),
            step(4, vec![ended(striker, 1, COMBAT), ended(giant, 3, COMBAT)]),
        ]
    );
}

/// CR 615.5: Comeuppance deals its damage back during the same combat damage
/// step, and one shield stops it together with the blocker's combat damage. The
/// event covers both kinds, so it names neither; each share names its own.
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
    let mut shares = vec![ended(bears, 2, COMBAT), ended(comeuppance, 1, NONCOMBAT)];
    shares.sort();
    assert_eq!(
        got,
        vec![
            (
                TargetRef::Player(P1),
                1,
                vec![ended(companion, 1, COMBAT)],
                Some(true)
            ),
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
        vec![(
            TargetRef::Object(creature),
            3,
            vec![ended(bolt, 3, NONCOMBAT)],
            Some(false)
        )]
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
        vec![(
            TargetRef::Player(P1),
            3,
            vec![ended(bolt, 3, NONCOMBAT)],
            Some(false)
        )]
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
    // A list without `kind` and `ended`, as an older build wrote it, says nothing about
    // them and is written back as it was.
    assert_eq!(
        prevented(std::slice::from_ref(&full))[0].2,
        vec![(ObjectId(1), 3, None, None)]
    );
    assert_eq!(serde_json::to_value(&full).unwrap(), json);

    // `ended: 0` is a fact and is written; only unknown is left out.
    json["data"]["hits"] = serde_json::json!([
        { "source_id": 1, "amount": 3, "kind": "Combat", "ended": 0 }
    ]);
    let known: GameEvent = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(
        prevented(std::slice::from_ref(&known))[0].2,
        vec![partial(ObjectId(1), 3, COMBAT)]
    );
    assert_eq!(serde_json::to_value(&known).unwrap(), json);
    assert_eq!(
        rules_projection(&known).unwrap(),
        rules_projection(&bare).unwrap()
    );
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

    let expected = vec![(
        TargetRef::Player(P1),
        2,
        vec![ended(attacker, 2, COMBAT)],
        Some(true),
    )];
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

/// A game of printed cards, played out to the end of the damage it is about.
struct Board {
    runner: GameRunner,
    cards: Vec<(&'static str, ObjectId)>,
    responses: Vec<Response>,
}

impl Board {
    /// Printed cards at P0's first main phase, with mana for the spells in hand.
    fn new(cards: &[(PlayerId, &'static str, Zone)]) -> Self {
        let db = shared_card_db().expect("the committed card fixture");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1] {
            let mut pool = vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 4];
            for color in [ManaType::Green, ManaType::Red] {
                pool.push(ManaUnit::new(color, ObjectId(0), false, vec![]));
            }
            scenario.with_mana_pool(player, pool);
        }
        let cards = cards
            .iter()
            .map(|&(player, name, zone)| (name, scenario.add_real_card(player, name, zone, db)))
            .collect();
        Self {
            runner: scenario.build(),
            cards,
            responses: Vec::new(),
        }
    }

    /// The first card of that name.
    fn id(&self, name: &str) -> ObjectId {
        self.ids(name).next().expect("a card of this board")
    }

    fn ids<'a>(&'a self, name: &'a str) -> impl Iterator<Item = ObjectId> + 'a {
        self.cards
            .iter()
            .filter(move |card| card.0 == name)
            .map(|card| card.1)
    }

    /// P1 casts the instant `name` in P0's main phase, at `target` if it has one.
    fn p1_casts(&mut self, name: &str, target: Option<TargetRef>) {
        self.runner
            .act(GameAction::PassPriority)
            .expect("P0 passes");
        let spell = self.id(name);
        let cast = self.runner.cast(spell);
        match target {
            Some(TargetRef::Player(player)) => cast.target_player(player),
            Some(TargetRef::Object(object)) => cast.target_object(object),
            None => cast,
        }
        .resolve();
    }

    /// P0 casts the instant `name` in their main phase, at `target`.
    fn p0_casts(&mut self, name: &str, target: TargetRef) {
        let spell = self.id(name);
        match target {
            TargetRef::Object(object) => self.runner.cast(spell).target_object(object),
            TargetRef::Player(player) => self.runner.cast(spell).target_player(player),
        }
        .commit();
        for _ in 0..2 {
            let response = respond(&mut self.runner, GameAction::PassPriority);
            self.responses.push(response);
        }
    }

    fn fight(
        &mut self,
        attackers: &[&str],
        blocks: &[(&str, &str)],
        answer: impl FnMut(&mut GameRunner) -> GameAction,
    ) {
        // A name given twice is two cards of that name.
        let nth = |names: &[&str], index: usize| {
            let earlier = names[..index].iter().filter(|n| **n == names[index]);
            self.ids(names[index])
                .nth(earlier.count())
                .expect("another such card")
        };
        let blockers: Vec<_> = blocks.iter().map(|block| block.0).collect();
        let blocks: Vec<_> = blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (nth(&blockers, index), self.id(block.1)))
            .collect();
        let attackers: Vec<_> = (0..attackers.len())
            .map(|index| nth(attackers, index))
            .collect();
        self.responses = fight_answering(&mut self.runner, &attackers, &blocks, answer);
    }

    /// The responses that dealt or prevented damage.
    fn hits(&self) -> impl Iterator<Item = &Response> {
        self.responses.iter().filter(|response| {
            response.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::DamageDealt { .. } | GameEvent::DamagePrevented { .. }
                )
            })
        })
    }

    /// What each of those responses dealt and prevented.
    fn outcomes(&self) -> Vec<(Vec<Dealt>, Vec<Prevented>)> {
        self.hits()
            .map(|response| (dealt(&response.events), prevented(&response.events)))
            .collect()
    }

    /// The same responses as P1's client receives them, for the adapter fixture.
    fn wire(&self) -> serde_json::Value {
        let cards: BTreeMap<_, _> = self
            .cards
            .iter()
            .map(|(name, id)| (id.0.to_string(), name))
            .collect();
        let responses: Vec<_> = self
            .hits()
            .map(|response| {
                serde_json::json!({ "combat": response.combat, "events": response.seen })
            })
            .collect();
        serde_json::json!({ "viewer": P1, "cards": cards, "responses": responses })
    }
}

/// Source, recipient and amount of one hit.
type Dealt = (ObjectId, TargetRef, u32);

fn dealt(events: &[GameEvent]) -> Vec<Dealt> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

/// `chooser` applies first the one of two offered effects that `wanted` picks out.
#[track_caller]
fn apply_first(
    runner: &GameRunner,
    chooser: PlayerId,
    wanted: impl Fn(&ReplacementCandidateSummary) -> bool,
) -> GameAction {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a choice, got {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, candidates.len()), (chooser, 2));
    let found: Vec<_> = (0..candidates.len())
        .filter(|&index| wanted(&candidates[index]))
        .collect();
    let [index] = found[..] else {
        panic!("expected one such effect, got {candidates:?}");
    };
    GameAction::ChooseReplacement { index }
}

/// A shield made by a resolved spell has no source on the battlefield to name, so its
/// candidate is known by its label.
fn is_mending_hands(candidate: &ReplacementCandidateSummary) -> bool {
    candidate
        .description
        .starts_with("Prevent damage with Mending Hands")
}

fn no_choice(runner: &mut GameRunner) -> GameAction {
    panic!("unexpected choice: {:?}", runner.state().waiting_for)
}

/// CR 616.1: the gain from Baneslayer Angel's lifelink waits for P0 to order Rhox
/// Faithmender and Leyline of Hope, between the hit and the shield's report.
fn lifelink_choice() -> Board {
    let mut board = Board::new(&[
        (P0, "Baneslayer Angel", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let rhox = board.id("Rhox Faithmender");
    board.fight(&["Baneslayer Angel"], &[], |runner| {
        apply_first(runner, P0, |effect| effect.source_id == rhox)
    });
    board
}

#[test]
fn a_lifelink_choice_reports_the_hit_and_then_its_shield() {
    let board = lifelink_choice();
    let angel = board.id("Baneslayer Angel");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(angel, to_p1.clone(), 1)], vec![]),
            (
                vec![],
                vec![(to_p1, 4, vec![partial(angel, 4, COMBAT)], Some(true))]
            ),
        ]
    );
    assert_eq!([board.runner.life(P0), board.runner.life(P1)], [23, 19]);
}

/// CR 615.7: P1 spends Mending Hands point by point, three on Hill Giant; the last falls
/// to Grizzly Bears, the only source left.
fn contested_shield() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let mut points = 0;
    board.fight(&["Hill Giant", "Grizzly Bears"], &[], |runner| {
        points += 1;
        prevent_point_action(
            runner.state(),
            P1,
            None,
            TargetRef::Player(P1),
            &[giant, bears],
            giant,
        )
    });
    assert_eq!(points, 3);
    board
}

#[test]
fn a_shield_spent_point_by_point_ends_a_hit_once() {
    let board = contested_shield();
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, to_p1.clone(), 1)],
            vec![(
                to_p1,
                4,
                vec![ended(giant, 3, COMBAT), partial(bears, 1, COMBAT)],
                Some(true)
            )]
        )]
    );
}

/// CR 615.5: Safe Passage stops Grizzly Bears' combat damage and Comeuppance's own damage
/// to War Mammoth. The batch is saved and loaded while Rhox Faithmender's lifelink waits.
fn mixed_kinds() -> Board {
    let mut board = Board::new(&[
        (P0, "War Mammoth", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P0, "Safe Passage", Zone::Hand),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    let passage = board.id("Safe Passage");
    board.runner.cast(passage).resolve();
    board.p1_casts("Comeuppance", None);
    let rhox = board.id("Rhox Faithmender");
    board.fight(
        &["War Mammoth", "Rhox Faithmender"],
        &[
            ("Grizzly Bears", "War Mammoth"),
            ("Hill Giant", "Rhox Faithmender"),
        ],
        |runner| {
            *runner = GameRunner::from_state(restore(&save(runner)).expect("the save loads"));
            apply_first(runner, P0, |effect| effect.source_id == rhox)
        },
    );
    board
}

#[test]
fn each_share_keeps_its_own_kind_through_a_saved_batch() {
    let board = mixed_kinds();
    let [mammoth, rhox, bears, giant, comeuppance] = [
        "War Mammoth",
        "Rhox Faithmender",
        "Grizzly Bears",
        "Hill Giant",
        "Comeuppance",
    ]
    .map(|name| board.id(name));
    let outcomes = board.outcomes();
    let [(before, none_yet), (after, reports)] = &outcomes[..] else {
        panic!("expected the hits, then the reports: {outcomes:?}");
    };
    // Reach: the damage no shield covers was dealt before the choice.
    assert_eq!(
        *before,
        vec![
            (mammoth, TargetRef::Object(bears), 2),
            (rhox, TargetRef::Object(giant), 1),
        ]
    );
    assert_eq!((none_yet.len(), after.len()), (0, 0));
    let mut reports = reports.clone();
    reports.sort_by_key(|report| report.0.clone());
    let mut expected = vec![
        (
            TargetRef::Player(P1),
            1,
            vec![ended(mammoth, 1, COMBAT)],
            Some(true),
        ),
        (
            TargetRef::Object(mammoth),
            3,
            vec![ended(bears, 2, COMBAT), ended(comeuppance, 1, NONCOMBAT)],
            None,
        ),
        (
            TargetRef::Object(rhox),
            3,
            vec![ended(giant, 3, COMBAT)],
            Some(true),
        ),
    ];
    expected.sort_by_key(|report| report.0.clone());
    assert_eq!(reports, expected);
}

/// CR 614.9: Palisade Giant takes both of Colossal Dreadmaw's hits, the 2 meant for
/// Grizzly Bears and the 4 meant for P1. Mending Hands stops one of them and part of the
/// other; what is left is dealt as one hit, so the shield ended none.
fn two_hits_one_ended() -> Board {
    let mut board = Board::new(&[
        (P0, "Colossal Dreadmaw", Zone::Battlefield),
        (P1, "Palisade Giant", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let giant = TargetRef::Object(board.id("Palisade Giant"));
    board.p1_casts("Mending Hands", Some(giant));
    board.fight(
        &["Colossal Dreadmaw"],
        &[("Grizzly Bears", "Colossal Dreadmaw")],
        no_choice,
    );
    board
}

#[test]
fn portions_that_meet_as_one_dealt_hit_did_not_end() {
    let board = two_hits_one_ended();
    let [dreadmaw, giant, bears] =
        ["Colossal Dreadmaw", "Palisade Giant", "Grizzly Bears"].map(|name| board.id(name));
    let to_giant = TargetRef::Object(giant);
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one response");
    };
    let mut dealt = dealt.clone();
    dealt.sort();
    let mut expected = vec![
        (dreadmaw, to_giant.clone(), 2),
        (bears, TargetRef::Object(dreadmaw), 2),
    ];
    expected.sort();
    assert_eq!(dealt, expected);
    assert_eq!(
        *reports,
        vec![(to_giant, 4, vec![partial(dreadmaw, 4, COMBAT)], Some(true))]
    );
}

/// The same with Baneslayer Angel's 2 and 3, meant for two Serra Angels. Her lifelink
/// waits for P0's choice, so the hit and the report come in different responses.
fn redirected_lifelink() -> Board {
    let mut board = Board::new(&[
        (P0, "Baneslayer Angel", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P1, "Palisade Giant", Zone::Battlefield),
        (P1, "Serra Angel", Zone::Battlefield),
        (P1, "Serra Angel", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    let giant = TargetRef::Object(board.id("Palisade Giant"));
    board.p1_casts("Mending Hands", Some(giant));
    let rhox = board.id("Rhox Faithmender");
    board.fight(
        &["Baneslayer Angel"],
        &[
            ("Serra Angel", "Baneslayer Angel"),
            ("Serra Angel", "Baneslayer Angel"),
        ],
        |runner| apply_first(runner, P0, |effect| effect.source_id == rhox),
    );
    board
}

#[test]
fn a_hit_dealt_before_a_choice_is_not_reported_as_ended_after_it() {
    let board = redirected_lifelink();
    let [baneslayer, giant] = ["Baneslayer Angel", "Palisade Giant"].map(|name| board.id(name));
    let to_giant = TargetRef::Object(giant);
    let back = board
        .ids("Serra Angel")
        .map(|serra| (serra, TargetRef::Object(baneslayer), 4))
        .collect();
    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(baneslayer, to_giant.clone(), 1)], vec![]),
            (
                vec![],
                vec![(
                    to_giant,
                    4,
                    vec![partial(baneslayer, 4, COMBAT)],
                    Some(true)
                )]
            ),
            // CR 510.4: without first strike, the Serra Angels hit in the second step.
            (back, vec![]),
        ]
    );
}

/// CR 615.7: P1 spends Mending Hands on 1 of Child of Night's 2 and all 3 of Hill
/// Giant's. Child of Night's lifelink then waits for P0's choice.
fn paused_leftover() -> Board {
    let mut board = Board::new(&[
        (P0, "Child of Night", Zone::Battlefield),
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "Rhox Faithmender", Zone::Battlefield),
        (P0, "Leyline of Hope", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    let [child, giant, rhox] =
        ["Child of Night", "Hill Giant", "Rhox Faithmender"].map(|name| board.id(name));
    let mut points = 0;
    board.fight(&["Child of Night", "Hill Giant"], &[], |runner| {
        if points == 4 {
            return apply_first(runner, P0, |effect| effect.source_id == rhox);
        }
        points += 1;
        prevent_point_action(
            runner.state(),
            P1,
            None,
            TargetRef::Player(P1),
            &[child, giant],
            if points == 1 { child } else { giant },
        )
    });
    board
}

#[test]
fn a_paused_report_keeps_the_ended_hit_beside_the_leftover() {
    let board = paused_leftover();
    let [child, giant] = ["Child of Night", "Hill Giant"].map(|name| board.id(name));
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(child, to_p1.clone(), 1)], vec![]),
            (
                vec![],
                vec![(
                    to_p1,
                    4,
                    vec![partial(child, 1, COMBAT), ended(giant, 3, COMBAT)],
                    Some(true)
                )]
            ),
        ]
    );
}

/// CR 615.5: Comeuppance deals back what it prevented, before the step's report.
fn comeuppance_alone() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    board.p1_casts("Comeuppance", None);
    board.fight(&["Hill Giant"], &[], no_choice);
    board
}

/// The same, with P0's Safe Passage stopping what Comeuppance deals back.
fn passage_then_comeuppance() -> Board {
    let mut board = Board::new(&[
        (P0, "War Mammoth", Zone::Battlefield),
        (P0, "Safe Passage", Zone::Hand),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    let passage = board.id("Safe Passage");
    board.runner.cast(passage).resolve();
    board.p1_casts("Comeuppance", None);
    board.fight(&["War Mammoth"], &[], no_choice);
    board
}

#[test]
fn comeuppance_ends_the_attackers_hit_whatever_becomes_of_its_own() {
    let board = comeuppance_alone();
    let [giant, comeuppance] = ["Hill Giant", "Comeuppance"].map(|name| board.id(name));
    let stopped = |attacker| {
        (
            TargetRef::Player(P1),
            3,
            vec![ended(attacker, 3, COMBAT)],
            Some(true),
        )
    };
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(comeuppance, TargetRef::Object(giant), 3)],
            vec![stopped(giant)]
        )]
    );

    let board = passage_then_comeuppance();
    let [mammoth, comeuppance] = ["War Mammoth", "Comeuppance"].map(|name| board.id(name));
    let reflected = (
        TargetRef::Object(mammoth),
        3,
        vec![ended(comeuppance, 3, NONCOMBAT)],
        Some(false),
    );
    assert_eq!(
        board.outcomes(),
        vec![(vec![], vec![reflected, stopped(mammoth)])]
    );
}

/// Comeuppance beside a blocked attacker, whose hits it doesn't stop.
fn comeuppance_mixed() -> Board {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P0, "War Mammoth", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Comeuppance", Zone::Hand),
    ]);
    board.p1_casts("Comeuppance", None);
    board.fight(
        &["Hill Giant", "War Mammoth"],
        &[("Grizzly Bears", "Hill Giant")],
        no_choice,
    );
    board
}

#[test]
fn comeuppance_leaves_a_blocked_attackers_hits_alone() {
    let board = comeuppance_mixed();
    let [giant, mammoth, bears, comeuppance] =
        ["Hill Giant", "War Mammoth", "Grizzly Bears", "Comeuppance"].map(|name| board.id(name));
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one response");
    };
    let mut dealt = dealt.clone();
    dealt.sort();
    let mut expected = vec![
        (comeuppance, TargetRef::Object(mammoth), 3),
        (giant, TargetRef::Object(bears), 3),
        (bears, TargetRef::Object(giant), 2),
    ];
    expected.sort();
    assert_eq!(dealt, expected);
    assert_eq!(
        *reports,
        vec![(
            TargetRef::Player(P1),
            3,
            vec![ended(mammoth, 3, COMBAT)],
            Some(true)
        )]
    );
}

/// Fog over thirteen attackers, the third of them blocked.
fn fog_swarm() -> Board {
    let mut cards = vec![(P0, "Llanowar Elves", Zone::Battlefield); 12];
    cards.extend([
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Fog", Zone::Hand),
    ]);
    let mut board = Board::new(&cards);
    board.p1_casts("Fog", None);
    let mut attackers = vec!["Llanowar Elves"; 12];
    attackers.insert(2, "Hill Giant");
    board.fight(&attackers, &[("Grizzly Bears", "Hill Giant")], no_choice);
    board
}

#[test]
fn fog_over_a_swarm_ends_every_hit_the_blocked_one_too() {
    let board = fog_swarm();
    let [giant, bears] = ["Hill Giant", "Grizzly Bears"].map(|name| board.id(name));
    let elves: Vec<_> = board
        .ids("Llanowar Elves")
        .map(|elf| ended(elf, 1, COMBAT))
        .collect();
    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one response");
    };
    assert_eq!((dealt.len(), elves.len()), (0, 12));
    let mut reports = reports.clone();
    reports.sort_by_key(|report| report.1);
    assert_eq!(
        reports,
        vec![
            (
                TargetRef::Object(giant),
                2,
                vec![ended(bears, 2, COMBAT)],
                Some(true)
            ),
            (
                TargetRef::Object(bears),
                3,
                vec![ended(giant, 3, COMBAT)],
                Some(true)
            ),
            (TargetRef::Player(P1), 12, elves, Some(true)),
        ]
    );
}

/// CR 616.1: P1 lets Mending Hands take 4 of Craw Wurm's 6, and Fog stops the rest.
fn rest_then_fog() -> Board {
    hands_and_fog(["Mending Hands", "Fog"])
}

fn fog_then_rest() -> Board {
    hands_and_fog(["Fog", "Mending Hands"])
}

fn hands_and_fog(casts: [&'static str; 2]) -> Board {
    let mut board = Board::new(&[
        (P0, "Craw Wurm", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
        (P1, "Fog", Zone::Hand),
    ]);
    for name in casts {
        let target = (name == "Mending Hands").then_some(TargetRef::Player(P1));
        board.p1_casts(name, target);
    }
    board.fight(&["Craw Wurm"], &[], |runner| {
        apply_first(runner, P1, is_mending_hands)
    });
    board
}

#[test]
fn of_two_shields_only_the_one_that_stops_the_rest_ends_the_hit() {
    for (board, hands_first) in [(rest_then_fog(), true), (fog_then_rest(), false)] {
        let wurm = board.id("Craw Wurm");
        let report = |amount, share| (TargetRef::Player(P1), amount, vec![share], Some(true));
        let mut reports = vec![
            report(4, partial(wurm, 4, COMBAT)),
            report(2, ended(wurm, 2, COMBAT)),
        ];
        // The reports follow the order the shields were made in.
        if !hands_first {
            reports.reverse();
        }
        assert_eq!(board.outcomes(), vec![(vec![], reports)]);
        assert_eq!(board.runner.life(P1), 20);
    }
}

/// CR 616.1: P1 lets Mending Hands take 4 of Craw Wurm's 6 before Furnace of Rath
/// doubles what is left.
fn doubled_rest() -> Board {
    let mut board = Board::new(&[
        (P0, "Craw Wurm", Zone::Battlefield),
        (P0, "Furnace of Rath", Zone::Battlefield),
        (P1, "Mending Hands", Zone::Hand),
    ]);
    board.p1_casts("Mending Hands", Some(TargetRef::Player(P1)));
    board.fight(&["Craw Wurm"], &[], |runner| {
        apply_first(runner, P1, is_mending_hands)
    });
    board
}

#[test]
fn a_rest_that_is_doubled_is_not_an_ended_hit() {
    let board = doubled_rest();
    let wurm = board.id("Craw Wurm");
    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(wurm, to_p1.clone(), 4)],
            vec![(to_p1, 4, vec![partial(wurm, 4, COMBAT)], Some(true))]
        )]
    );
    assert_eq!(board.runner.life(P1), 16);
}

/// P0 casts Shock at P1, who has cast `shield` on themselves.
fn shock_into(shield: &'static str) -> Board {
    let mut board = Board::new(&[(P0, "Shock", Zone::Hand), (P1, shield, Zone::Hand)]);
    board.p1_casts(shield, Some(TargetRef::Player(P1)));
    board.p0_casts("Shock", TargetRef::Player(P1));
    board
}

#[test]
fn a_spell_hit_says_whether_the_shield_ended_it() {
    let to_p1 = TargetRef::Player(P1);
    let board = shock_into("Heal");
    let shock = board.id("Shock");
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(shock, to_p1.clone(), 1)],
            vec![(
                to_p1.clone(),
                1,
                vec![partial(shock, 1, NONCOMBAT)],
                Some(false)
            )]
        )]
    );

    let board = shock_into("Mending Hands");
    let shock = board.id("Shock");
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![(to_p1, 2, vec![ended(shock, 2, NONCOMBAT)], Some(false))]
        )]
    );
}

/// CR 615.1a: Temple Altisaur's "prevent all but 1" leaves 1 of P0's Lightning Bolt on
/// P1's other Dinosaur.
#[test]
fn temple_altisaur_leaves_one_of_a_bolts_damage() {
    let mut board = Board::new(&[
        (P1, "Temple Altisaur", Zone::Battlefield),
        (P1, "Colossal Dreadmaw", Zone::Battlefield),
        (P0, "Lightning Bolt", Zone::Hand),
    ]);
    let [dreadmaw, bolt] = ["Colossal Dreadmaw", "Lightning Bolt"].map(|name| board.id(name));
    let to_dreadmaw = TargetRef::Object(dreadmaw);
    board.p0_casts("Lightning Bolt", to_dreadmaw.clone());

    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bolt, to_dreadmaw.clone(), 1)],
            vec![(
                to_dreadmaw,
                2,
                vec![partial(bolt, 2, NONCOMBAT)],
                Some(false)
            )]
        )]
    );
}

/// CR 615.1a: in combat Temple Altisaur leaves 1 of Hill Giant's 3 damage on the
/// blocking Colossal Dreadmaw; the Dreadmaw's own 6 are dealt.
#[test]
fn temple_altisaur_leaves_one_of_combat_damage_and_the_blocker_still_hits() {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Temple Altisaur", Zone::Battlefield),
        (P1, "Colossal Dreadmaw", Zone::Battlefield),
    ]);
    let [giant, dreadmaw] = ["Hill Giant", "Colossal Dreadmaw"].map(|name| board.id(name));
    board.fight(
        &["Hill Giant"],
        &[("Colossal Dreadmaw", "Hill Giant")],
        no_choice,
    );

    let [(dealt, reports)] = &board.outcomes()[..] else {
        panic!("expected one combat damage response");
    };
    let mut dealt = dealt.clone();
    dealt.sort();
    let mut expected = vec![
        (giant, TargetRef::Object(dreadmaw), 1),
        (dreadmaw, TargetRef::Object(giant), 6),
    ];
    expected.sort();
    assert_eq!(dealt, expected);
    assert_eq!(
        *reports,
        vec![(
            TargetRef::Object(dreadmaw),
            2,
            vec![partial(giant, 2, COMBAT)],
            Some(true)
        )]
    );
}

/// CR 615.8: Awe Strike ends P0's unblocked Hill Giant's combat damage and gains P1
/// that much life.
#[test]
fn awe_strike_ends_an_attackers_combat_damage_and_gains_that_much_life() {
    let mut board = Board::new(&[
        (P0, "Hill Giant", Zone::Battlefield),
        (P1, "Awe Strike", Zone::Hand),
    ]);
    let giant = board.id("Hill Giant");
    board.p1_casts("Awe Strike", Some(TargetRef::Object(giant)));
    board.fight(&["Hill Giant"], &[], no_choice);

    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![],
            vec![(to_p1, 3, vec![ended(giant, 3, COMBAT)], Some(true))]
        )]
    );
    assert_eq!([board.runner.life(P0), board.runner.life(P1)], [20, 23]);
}

/// CR 702.16e: White Knight's protection from black prevents the 2 combat damage of a
/// Bloodletter that survived its first strike.
#[test]
fn protection_from_black_prevents_bloodletters_two_combat_damage() {
    let mut board = Board::new(&[
        (P0, "Bloodletter", Zone::Battlefield),
        (P1, "White Knight", Zone::Battlefield),
    ]);
    let [bloodletter, knight] = ["Bloodletter", "White Knight"].map(|name| board.id(name));
    board.fight(
        &["Bloodletter"],
        &[("White Knight", "Bloodletter")],
        no_choice,
    );

    assert_eq!(
        board.outcomes(),
        vec![
            (vec![(knight, TargetRef::Object(bloodletter), 2)], vec![]),
            (
                vec![],
                vec![(
                    TargetRef::Object(knight),
                    2,
                    vec![ended(bloodletter, 2, COMBAT)],
                    Some(true)
                )]
            ),
        ]
    );
}

/// CR 615.10: Urza's Armor prevents 1 of each simultaneous hit, in one report: Grizzly
/// Bears still deals 1, Llanowar Elves nothing.
#[test]
fn urzas_armor_prevents_one_of_each_unblocked_attackers_damage() {
    let mut board = Board::new(&[
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
    ]);
    let [bears, elves] = ["Grizzly Bears", "Llanowar Elves"].map(|name| board.id(name));
    board.fight(&["Grizzly Bears", "Llanowar Elves"], &[], no_choice);

    let to_p1 = TargetRef::Player(P1);
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(bears, to_p1.clone(), 1)],
            vec![(
                to_p1,
                2,
                vec![partial(bears, 1, COMBAT), ended(elves, 1, COMBAT)],
                Some(true)
            )]
        )]
    );
    assert_eq!(board.runner.life(P1), 19);
}

/// CR 615.10 + CR 614.9: P1's Palisade Giant takes all of Steam Blast's hits on P1's side:
/// 1 meant for P1 (Urza's Armor prevented the other), 2 for Grizzly Bears and its own 2.
/// Each Shield of the Realm prevents 2 of those 5 together, and one of them has to end the
/// hit of 1 and take 1 of the next. Each hit counts by its own rest.
#[test]
fn a_shield_counts_each_hit_it_ended_of_several_that_meet() {
    let mut board = Board::new(&[
        (P0, "Steam Blast", Zone::Hand),
        (P1, "Palisade Giant", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P1, "Urza's Armor", Zone::Battlefield),
        (P1, "Shield of the Realm", Zone::Battlefield),
        (P1, "Shield of the Realm", Zone::Battlefield),
    ]);
    let [blast, giant, armor] =
        ["Steam Blast", "Palisade Giant", "Urza's Armor"].map(|name| board.id(name));
    let shields: Vec<_> = board.ids("Shield of the Realm").collect();
    for shield in shields {
        attach_to(board.runner.state_mut(), shield, giant);
    }
    board.runner.cast(blast).commit();
    respond(&mut board.runner, GameAction::PassPriority);
    respond(&mut board.runner, GameAction::PassPriority);
    // CR 616.1: the Armor first, or the hit is the Giant's before it can prevent any of it.
    let armor_first = apply_first(&board.runner, P1, |effect| effect.source_id == armor);
    let response = respond(&mut board.runner, armor_first);
    board.responses.push(response);

    let [to_giant, to_p0, to_p1] = [
        TargetRef::Object(giant),
        TargetRef::Player(P0),
        TargetRef::Player(P1),
    ];
    let by_a_shield = (
        to_giant.clone(),
        2,
        vec![ended(blast, 2, NONCOMBAT)],
        Some(false),
    );
    assert_eq!(
        board.outcomes(),
        vec![(
            vec![(blast, to_p0, 2), (blast, to_giant, 1)],
            vec![
                by_a_shield.clone(),
                by_a_shield,
                (to_p1, 1, vec![partial(blast, 1, NONCOMBAT)], Some(false))
            ]
        )]
    );
}

/// The boards above as P1's client receives them. The client's animation tests read this
/// file.
#[test]
fn prevented_damage_batches_match_the_adapter_fixture() {
    let wire = serde_json::json!({
        "lifelink_choice": lifelink_choice().wire(),
        "contested_shield": contested_shield().wire(),
        "mixed_kinds": mixed_kinds().wire(),
        "two_hits_one_ended": two_hits_one_ended().wire(),
        "redirected_lifelink": redirected_lifelink().wire(),
        "paused_leftover": paused_leftover().wire(),
        "comeuppance_alone": comeuppance_alone().wire(),
        "passage_then_comeuppance": passage_then_comeuppance().wire(),
        "comeuppance_mixed": comeuppance_mixed().wire(),
        "fog_swarm": fog_swarm().wire(),
        "rest_then_fog": rest_then_fog().wire(),
        "fog_then_rest": fog_then_rest().wire(),
        "doubled_rest": doubled_rest().wire(),
        "shock_heal": shock_into("Heal").wire(),
        "shock_mending_hands": shock_into("Mending Hands").wire(),
    });

    const PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/adapter-contract/prevented_damage_batches.json"
    );
    const UPDATE_VAR: &str = "PHASE_UPDATE_PREVENTED_DAMAGE_FIXTURE";
    if std::env::var_os(UPDATE_VAR).as_deref() == Some(std::ffi::OsStr::new("1")) {
        let mut text = serde_json::to_string_pretty(&wire).unwrap();
        text.push('\n');
        std::fs::write(PATH, text).expect("write prevented-damage adapter fixture");
    } else {
        let text = std::fs::read_to_string(PATH).expect("read prevented-damage adapter fixture");
        let expected: serde_json::Value =
            serde_json::from_str(&text).expect("parse adapter fixture");
        pretty_assertions::assert_eq!(wire, expected, "regenerate with {UPDATE_VAR}=1");
    }
}
