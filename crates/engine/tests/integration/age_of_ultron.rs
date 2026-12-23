//! Age of Ultron chapters I and III, and Summon: Knights of Round chapter V,
//! through the production Saga pipeline.
//!
//! Chapter I ("For each opponent, destroy up to one target nonartifact
//! creature that player controls.") is the per-opponent target fanout: one
//! optional creature target per opponent, each drawn from that opponent's
//! creatures. The opponents are affected, not targeted (CR 115.10a), so no
//! player is offered or becomes a target and player hexproof is irrelevant
//! (CR 702.11c). These tests pin that behavior.
//!
//! Chapter III ("Artifact creatures you control gain deathtouch until end of
//! turn. Put a +1/+1 counter on each of them.") binds "each of them" to the
//! grant's population (CR 608.2c + CR 611.2c). This file also holds the
//! second member of the "<mass clause>. Put N counters on each of them."
//! class, Summon: Knights of Round chapter V ("Other creatures you control get
//! +2/+2 until end of turn. Put an indestructible counter on each of them.").
//! Both chapters' counters read the set the first sentence recorded.
//!
//! Every test drives the lore-counter chapter triggers (CR 714.2b,
//! CR 714.3c) and asserts the completion boundary (`Priority` with an empty
//! stack).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::targeting::player_is_legal_target;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

// Verbatim Oracle text (MTGJSON). The `\u{2014}` escapes are the printed
// em-dashes.
const AGE_OF_ULTRON: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI \u{2014} For each opponent, destroy up to one target nonartifact creature that player controls.\nII \u{2014} For each opponent, you create a 2/2 colorless Robot Villain artifact creature token.\nIII \u{2014} Artifact creatures you control gain deathtouch until end of turn. Put a +1/+1 counter on each of them.";

const KNIGHTS_OF_ROUND: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after V.)\nI, II, III, IV \u{2014} Create three 2/2 white Knight creature tokens.\nV \u{2014} Ultimate End \u{2014} Other creatures you control get +2/+2 until end of turn. Put an indestructible counter on each of them.\nIndestructible";

const LEYLINE_OF_SANCTITY: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou have hexproof. (You can't be the target of spells or abilities your opponents control.)";

fn lore_count(runner: &GameRunner, saga: ObjectId) -> u32 {
    runner.state().objects[&saga]
        .counters(Reader::Outside)
        .get(&CounterType::Lore)
        .copied()
        .unwrap_or(0)
}

/// One target prompt answered while firing a chapter: the legal set offered
/// and the choice submitted.
#[derive(Debug)]
struct TargetVisit {
    legal: Vec<TargetRef>,
    picked: Option<TargetRef>,
}

/// What firing one chapter asked for.
#[derive(Debug)]
struct ChapterOutcome {
    visits: Vec<TargetVisit>,
    /// Every event from the phase advance that fired the chapter and from each
    /// action that answered or resolved it.
    events: Vec<GameEvent>,
}

impl ChapterOutcome {
    /// Every player offered as a legal target by any recorded prompt.
    fn offered_players(&self) -> Vec<TargetRef> {
        self.visits
            .iter()
            .flat_map(|visit| visit.legal.iter())
            .filter(|target| matches!(target, TargetRef::Player(_)))
            .cloned()
            .collect()
    }

    /// Whether the chapter's mass counter instruction resolved: the
    /// `PutCounterAll` resolver's terminal event for this source. It is emitted
    /// even when the recorded set is empty, so it proves the instruction ran.
    fn put_counter_all_resolved(&self, source: ObjectId) -> bool {
        self.events.iter().any(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::PutCounterAll,
                    source_id,
                    ..
                } if *source_id == source
            )
        })
    }

    /// The objects that received a counter of `counter_type`, sorted.
    fn counter_recipients(&self, counter_type: &CounterType) -> Vec<ObjectId> {
        let mut ids: Vec<ObjectId> = self
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CounterAdded {
                    object_id,
                    counter_type: added,
                    ..
                } if added == counter_type => Some(*object_id),
                _ => None,
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// The targets announced while firing the chapter (CR 115.1 +
    /// CR 601.2c / CR 603.3d), in event order.
    fn became_targets(&self) -> Vec<TargetRef> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::BecomesTarget { target, .. } => Some(target.clone()),
                _ => None,
            })
            .collect()
    }
}

/// Seed `lore_before` lore counters on the saga, park in P0's upkeep, advance
/// to precombat main (CR 714.3c adds the next counter and fires the chapter),
/// and resolve the stack. `pick` decides each target prompt from its legal
/// set (`None` declines an optional slot). Every prompt is recorded so the
/// test can prove which objects were offered — and that no player was.
fn fire_chapter(
    runner: &mut GameRunner,
    saga: ObjectId,
    lore_before: u32,
    mut pick: impl FnMut(usize, &[TargetRef]) -> Option<TargetRef>,
) -> ChapterOutcome {
    if lore_before > 0 {
        runner
            .state_mut()
            .objects
            .get_mut(&saga)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Lore, lore_before);
    }
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    let events = runner.advance_to_phase_collecting_events(Phase::PreCombatMain);
    assert_eq!(
        lore_count(runner, saga),
        lore_before + 1,
        "CR 714.3c must add the next lore counter and fire the chapter"
    );

    let mut outcome = ChapterOutcome {
        visits: Vec::new(),
        events,
    };
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TargetSelection { selection, .. }
            | WaitingFor::TriggerTargetSelection { selection, .. } => {
                let current_legal_targets = selection.current_legal_targets.clone();
                let visit = outcome.visits.len();
                let picked = pick(visit, &current_legal_targets);
                outcome.visits.push(TargetVisit {
                    legal: current_legal_targets,
                    picked: picked.clone(),
                });
                let result = runner
                    .act(GameAction::ChooseTarget { target: picked })
                    .expect("answer the target prompt");
                outcome.events.extend(result.events);
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                let result = runner.act(GameAction::PassPriority).expect("pass priority");
                outcome.events.extend(result.events);
            }
            other => panic!("unexpected prompt while resolving the chapter: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "the chapter must resolve, waiting_for={:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "completion boundary is Priority with an empty stack, got {:?}",
        runner.state().waiting_for
    );
    outcome
}

/// The most recently recorded tracked set, sorted: the set the chapter's
/// first sentence recorded for its "each of them" to read.
fn newest_tracked_set(runner: &GameRunner) -> Vec<ObjectId> {
    let mut ids = runner
        .state()
        .tracked_object_sets
        .iter()
        .max_by_key(|(id, _)| id.0)
        .map(|(_, members)| members.clone())
        .unwrap_or_default();
    ids.sort();
    ids
}

/// Leave a non-empty set from an earlier resolution behind, as any resolved
/// "those creatures" spell would, so a counter step that failed to read its
/// own chapter's set would fall back to this one.
fn seed_stale_tracked_set(runner: &mut GameRunner, members: Vec<ObjectId>) {
    let state = runner.state_mut();
    let id = TrackedSetId(state.next_tracked_set_id);
    state.next_tracked_set_id += 1;
    state.tracked_object_sets.insert(id, members);
    state.chain_tracked_set_id = None;
}

fn object_ids(refs: &[TargetRef]) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = refs
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    ids.sort();
    ids
}

fn sorted_pair(a: ObjectId, b: ObjectId) -> Vec<ObjectId> {
    let mut pair = vec![a, b];
    pair.sort();
    pair
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|obj| {
            obj.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
        })
        .unwrap_or(0)
}

fn has_deathtouch(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .keywords
        .iter()
        .any(|keyword| matches!(keyword, Keyword::Deathtouch))
}

/// Two bears per opponent: each prompt must offer that opponent's whole pool,
/// and the unchosen bear must survive, which an untargeted sweep would destroy.
fn two_bears_each(scenario: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId, ObjectId) {
    let bear1a = scenario.add_creature(P1, "P1 Bear A", 2, 2).id();
    let bear1b = scenario.add_creature(P1, "P1 Bear B", 2, 2).id();
    let bear2a = scenario.add_creature(P2, "P2 Bear A", 2, 2).id();
    let bear2b = scenario.add_creature(P2, "P2 Bear B", 2, 2).id();
    (bear1a, bear1b, bear2a, bear2b)
}

fn add_ultron_saga(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Age of Ultron", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(AGE_OF_ULTRON)
        .id()
}

fn three_seat_table() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn top_libraries(scenario: &mut GameScenario) {
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Plains"; 10]);
    }
}

/// CR 115.1 + CR 115.10a + CR 603.3d: chapter I destroys one creature per
/// opponent. Each prompt offers exactly its own opponent's creatures, no
/// player is ever offered, and only the chosen creatures become targets.
#[test]
fn chapter_one_destroys_one_creature_per_opponent_without_targeting_a_player() {
    let mut scenario = three_seat_table();
    let saga = add_ultron_saga(&mut scenario);
    let (bear1a, bear1b, bear2a, bear2b) = two_bears_each(&mut scenario);
    top_libraries(&mut scenario);
    let mut runner = scenario.build();

    let outcome = fire_chapter(&mut runner, saga, 0, |visit, legal| {
        let want = [bear1a, bear2a][visit.min(1)];
        if legal.contains(&TargetRef::Object(want)) {
            Some(TargetRef::Object(want))
        } else {
            object_ids(legal).first().map(|id| TargetRef::Object(*id))
        }
    });

    assert!(
        outcome.offered_players().is_empty(),
        "CR 115.10a: no player may be offered as a target; visits: {:?}",
        outcome.visits
    );
    assert_eq!(
        outcome.visits.len(),
        2,
        "one prompt per opponent; visits: {:?}",
        outcome.visits
    );
    assert_eq!(
        object_ids(&outcome.visits[0].legal),
        sorted_pair(bear1a, bear1b),
        "the first prompt offers exactly P1's creatures"
    );
    assert_eq!(
        object_ids(&outcome.visits[1].legal),
        sorted_pair(bear2a, bear2b),
        "the second prompt offers exactly P2's creatures"
    );
    let became_targets = outcome.became_targets();
    for id in [bear1a, bear2a] {
        assert!(
            became_targets.contains(&TargetRef::Object(id)),
            "reach: each chosen creature becomes a target; got {became_targets:?}"
        );
    }
    for id in [bear1b, bear2b] {
        assert!(
            !became_targets.contains(&TargetRef::Object(id)),
            "an unchosen creature never becomes a target; got {became_targets:?}"
        );
    }
    assert!(
        !became_targets
            .iter()
            .any(|t| matches!(t, TargetRef::Player(_))),
        "CR 115.10a: no player becomes a target; got {became_targets:?}"
    );

    let state = runner.state();
    for (label, id) in [("P1-A", bear1a), ("P2-A", bear2a)] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Graveyard,
            "{label} was chosen and must be destroyed"
        );
    }
    for (label, id) in [("P1-B", bear1b), ("P2-B", bear2b)] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "{label} was not chosen and must survive — one target per opponent, not a sweep"
        );
    }
}

/// CR 115.1 + CR 702.11c + CR 115.10a: hexproof stops spells and abilities
/// from targeting the player, but chapter I targets only creatures, so the
/// hexproof opponent's creature is still destroyed and the hexproof player
/// never becomes a target.
#[test]
fn chapter_one_destroys_the_hexproof_opponents_creature() {
    let mut scenario = three_seat_table();
    let saga = add_ultron_saga(&mut scenario);
    scenario
        .add_creature(P1, "Leyline of Sanctity", 0, 0)
        .as_enchantment()
        .from_oracle_text(LEYLINE_OF_SANCTITY);
    let (bear1a, bear1b, bear2a, bear2b) = two_bears_each(&mut scenario);
    top_libraries(&mut scenario);
    let mut runner = scenario.build();

    // Reach-guard: P1 actually has hexproof, P2 does not.
    assert!(
        !player_is_legal_target(runner.state(), P1, saga, P0),
        "reach: P1 must have hexproof against P0's saga ability"
    );
    assert!(
        player_is_legal_target(runner.state(), P2, saga, P0),
        "reach: P2 must be targetable (control)"
    );

    let outcome = fire_chapter(&mut runner, saga, 0, |visit, legal| {
        let want = [bear1a, bear2a][visit.min(1)];
        if legal.contains(&TargetRef::Object(want)) {
            Some(TargetRef::Object(want))
        } else {
            object_ids(legal).first().map(|id| TargetRef::Object(*id))
        }
    });

    assert!(
        outcome.offered_players().is_empty(),
        "CR 115.10a: no player may be offered as a target; visits: {:?}",
        outcome.visits
    );
    let became_targets = outcome.became_targets();
    assert!(
        became_targets.contains(&TargetRef::Object(bear1a)),
        "reach: the hexproof opponent's creature becomes a target; got {became_targets:?}"
    );
    assert!(
        !became_targets
            .iter()
            .any(|t| matches!(t, TargetRef::Player(_))),
        "CR 115.10a: no player, the hexproof P1 included, becomes a target; got {became_targets:?}"
    );
    let state = runner.state();
    assert_eq!(
        state.objects[&bear1a].zone,
        Zone::Graveyard,
        "the hexproof opponent's chosen creature must still be destroyed"
    );
    assert_eq!(
        state.objects[&bear2a].zone,
        Zone::Graveyard,
        "control: the other opponent's chosen creature is destroyed"
    );
    for (label, id) in [("P1-B", bear1b), ("P2-B", bear2b)] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "{label} was not chosen and must survive"
        );
    }
}

/// CR 115.6: each opponent's "up to one" slot may choose zero targets (Mass
/// Mutiny ruling: "You simply won't choose a target for that opponent.").
/// Declining P2's slot destroys only P1's creature and still completes
/// cleanly.
#[test]
fn chapter_one_decline_leaves_that_opponents_creatures_alive() {
    let mut scenario = three_seat_table();
    let saga = add_ultron_saga(&mut scenario);
    let (bear1a, bear1b, bear2a, bear2b) = two_bears_each(&mut scenario);
    top_libraries(&mut scenario);
    let mut runner = scenario.build();

    let outcome = fire_chapter(&mut runner, saga, 0, |visit, legal| match visit {
        0 => Some(TargetRef::Object(bear1a)),
        _ if legal.is_empty() => None,
        _ => None,
    });

    assert!(
        outcome.offered_players().is_empty(),
        "CR 115.10a: no player may be offered as a target; visits: {:?}",
        outcome.visits
    );
    assert_eq!(
        outcome.visits.len(),
        2,
        "reach: P2's slot was offered before it was declined; visits: {:?}",
        outcome.visits
    );
    assert_eq!(
        object_ids(&outcome.visits[1].legal),
        sorted_pair(bear2a, bear2b),
        "reach: the declined prompt is P2's"
    );
    assert_eq!(outcome.visits[1].picked, None, "P2's slot was declined");
    let state = runner.state();
    assert_eq!(
        state.objects[&bear1a].zone,
        Zone::Graveyard,
        "P1's chosen creature must be destroyed"
    );
    for (label, id) in [("P1-B", bear1b), ("P2-A", bear2a), ("P2-B", bear2b)] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "{label} must survive the declined slot"
        );
    }
}

/// CR 115.6: an opponent with no creatures simply offers no target for their
/// slot (Mass Mutiny ruling: "You can cast Mass Mutiny even if an opponent
/// doesn't control any creatures.") and the chapter still destroys the other
/// opponent's creature and completes cleanly.
#[test]
fn chapter_one_skips_an_opponent_with_no_creatures() {
    let mut scenario = three_seat_table();
    let saga = add_ultron_saga(&mut scenario);
    let bear1a = scenario.add_creature(P1, "P1 Bear A", 2, 2).id();
    let bear1b = scenario.add_creature(P1, "P1 Bear B", 2, 2).id();
    top_libraries(&mut scenario);
    let mut runner = scenario.build();

    let outcome = fire_chapter(&mut runner, saga, 0, |visit, legal| match visit {
        0 => Some(TargetRef::Object(bear1a)),
        _ => object_ids(legal).first().map(|id| TargetRef::Object(*id)),
    });

    assert!(
        outcome.offered_players().is_empty(),
        "CR 115.10a: no player may be offered as a target; visits: {:?}",
        outcome.visits
    );
    assert_eq!(
        outcome.visits.len(),
        1,
        "exactly one prompt: P2 controls no creature, so P2's slot raises none; visits: {:?}",
        outcome.visits
    );
    assert_eq!(
        object_ids(&outcome.visits[0].legal),
        sorted_pair(bear1a, bear1b),
        "the one prompt is P1's and offers exactly P1's creatures"
    );
    let state = runner.state();
    assert_eq!(
        state.objects[&bear1a].zone,
        Zone::Graveyard,
        "P1's chosen creature must be destroyed"
    );
    assert_eq!(
        state.objects[&bear1b].zone,
        Zone::Battlefield,
        "P1's unchosen creature must survive"
    );
}

/// CR 608.2c + CR 611.2c: chapter III puts a +1/+1 counter on exactly the
/// pump set — the artifact creatures you control — and grants them
/// deathtouch. Nonartifact creatures, noncreature artifacts, and the
/// opponent's artifact creatures are excluded. Under the old shape the
/// counters never landed (unbound `ParentTarget`).
#[test]
fn chapter_three_counters_land_exactly_on_the_pump_set() {
    let mut scenario = three_seat_table();
    let saga = add_ultron_saga(&mut scenario);
    let robo1 = scenario
        .add_creature(P0, "P0 Robo A", 2, 2)
        .as_artifact_creature()
        .id();
    let robo2 = scenario
        .add_creature(P0, "P0 Robo B", 2, 2)
        .as_artifact_creature()
        .id();
    let bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let orb = scenario.add_creature(P0, "P0 Orb", 0, 0).as_artifact().id();
    let enemybot = scenario
        .add_creature(P1, "P1 Enemybot", 2, 2)
        .as_artifact_creature()
        .id();
    top_libraries(&mut scenario);
    let mut runner = scenario.build();

    let outcome = fire_chapter(&mut runner, saga, 2, |_, _| None);

    assert!(
        outcome.visits.is_empty(),
        "chapter III is untargeted and must raise no target prompt; visits: {:?}",
        outcome.visits
    );
    for (label, id) in [("robo1", robo1), ("robo2", robo2)] {
        assert_eq!(
            plus_one_counters(&runner, id),
            1,
            "{label} is in the pump set and must hold one counter"
        );
        assert!(
            has_deathtouch(&runner, id),
            "{label} is in the pump set and must have deathtouch"
        );
    }
    for (label, id) in [("bear", bear), ("orb", orb), ("enemybot", enemybot)] {
        assert_eq!(
            plus_one_counters(&runner, id),
            0,
            "{label} is outside the pump set and must hold no counters"
        );
        assert!(
            !has_deathtouch(&runner, id),
            "{label} is outside the pump set and must not gain deathtouch"
        );
    }
    // CR 608.2c + CR 611.2c: "each of them" is the set the grant recorded when
    // it began, and the counters go to exactly that set.
    let pump_set = sorted_pair(robo1, robo2);
    assert_eq!(
        newest_tracked_set(&runner),
        pump_set,
        "the grant records the artifact creatures it affected"
    );
    assert_eq!(
        outcome.counter_recipients(&CounterType::Plus1Plus1),
        pump_set,
        "the counters land on the recorded set"
    );
}

/// CR 608.2c + CR 611.2c: with no artifact creatures, the grant records an
/// empty set, and chapter III's counter instruction still resolves and places
/// no counters. A set left by an earlier resolution holds the bear, so a
/// counter step that missed its own chapter's set would put a counter on it.
#[test]
fn chapter_three_with_no_artifacts_is_a_clean_noop() {
    let mut scenario = three_seat_table();
    let saga = add_ultron_saga(&mut scenario);
    let bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    top_libraries(&mut scenario);
    let mut runner = scenario.build();
    seed_stale_tracked_set(&mut runner, vec![bear]);

    let outcome = fire_chapter(&mut runner, saga, 2, |_, _| None);

    assert!(
        outcome.visits.is_empty(),
        "no target prompt may be raised; visits: {:?}",
        outcome.visits
    );
    assert!(
        outcome.put_counter_all_resolved(saga),
        "reach: chapter III's counter instruction resolved; events: {:?}",
        outcome.events
    );
    assert_eq!(
        newest_tracked_set(&runner),
        Vec::<ObjectId>::new(),
        "the grant affected nothing and records an empty set"
    );
    assert_eq!(
        plus_one_counters(&runner, bear),
        0,
        "the earlier resolution's set is not chapter III's"
    );
    assert!(!has_deathtouch(&runner, bear));
    assert_eq!(plus_one_counters(&runner, saga), 0);
}

fn indestructible_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|obj| {
            obj.counters(Reader::Outside)
                .get(&CounterType::Keyword(KeywordKind::Indestructible))
                .copied()
        })
        .unwrap_or(0)
}

/// CR 608.2c + CR 611.2c + CR 122.1b: Summon: Knights of Round chapter V puts
/// an indestructible counter on each of the pumped creatures: the other
/// creatures you control. The Saga itself ("Other") and the opponent's
/// creature are excluded, and the placement is untargeted (CR 115.10a), so no
/// prompt is raised.
#[test]
fn knights_of_round_chapter_five_counters_land_on_other_creatures_you_control() {
    let mut scenario = three_seat_table();
    let saga = scenario
        .add_creature(P0, "Summon: Knights of Round", 3, 3)
        .as_enchantment()
        .as_creature()
        .with_subtypes(vec!["Saga", "Knight"])
        .from_oracle_text_with_keywords(&["Indestructible"], KNIGHTS_OF_ROUND)
        .id();
    let bear_a = scenario.add_creature(P0, "P0 Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "P0 Bear B", 2, 2).id();
    let enemy_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    top_libraries(&mut scenario);
    let mut runner = scenario.build();

    let outcome = fire_chapter(&mut runner, saga, 4, |_, _| None);

    assert!(
        outcome.visits.is_empty(),
        "chapter V is untargeted and must raise no target prompt; visits: {:?}",
        outcome.visits
    );
    for (label, id) in [("bear A", bear_a), ("bear B", bear_b)] {
        assert_eq!(
            runner.state().objects[&id].power(Reader::Outside),
            Some(4),
            "reach: {label} is in the pump set and gets +2/+2"
        );
        assert_eq!(
            indestructible_counters(&runner, id),
            1,
            "{label} is in the pump set and must hold one indestructible counter"
        );
    }
    assert_eq!(
        indestructible_counters(&runner, enemy_bear),
        0,
        "the opponent's creature is outside the pump set"
    );
    // Reach-guard on the same event stream as the negative below: the
    // counter-placement events of this resolution reach `outcome.events`.
    for (label, id) in [("bear A", bear_a), ("bear B", bear_b)] {
        assert!(
            outcome.events.iter().any(|event| matches!(
                event,
                GameEvent::CounterAdded { object_id, counter_type, .. }
                    if *object_id == id
                        && *counter_type == CounterType::Keyword(KeywordKind::Indestructible)
            )),
            "reach: {label}'s indestructible CounterAdded event is in outcome.events; events: {:?}",
            outcome.events
        );
    }
    let saga_counter_events = outcome
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CounterAdded { object_id, counter_type, .. }
                    if *object_id == saga
                        && *counter_type == CounterType::Keyword(KeywordKind::Indestructible)
            )
        })
        .count();
    assert_eq!(
        saga_counter_events, 0,
        "the Saga is not an \"other\" creature and must receive no indestructible counter"
    );
    // CR 608.2c + CR 611.2c: "each of them" is the set the pump recorded when
    // it began, and the counters go to exactly that set.
    let pump_set = sorted_pair(bear_a, bear_b);
    assert_eq!(
        newest_tracked_set(&runner),
        pump_set,
        "the pump records the other creatures you control"
    );
    assert_eq!(
        outcome.counter_recipients(&CounterType::Keyword(KeywordKind::Indestructible)),
        pump_set,
        "the counters land on the recorded set"
    );
}

/// CR 608.2c + CR 611.2c: with no other creature, the pump records an empty
/// set and chapter V places no counter. A set left by an earlier resolution
/// holds the Saga itself, so a counter step that missed its own chapter's set
/// would put an indestructible counter on it.
#[test]
fn knights_of_round_chapter_five_with_no_other_creature_places_no_counter() {
    let mut scenario = three_seat_table();
    let saga = scenario
        .add_creature(P0, "Summon: Knights of Round", 3, 3)
        .as_enchantment()
        .as_creature()
        .with_subtypes(vec!["Saga", "Knight"])
        .from_oracle_text_with_keywords(&["Indestructible"], KNIGHTS_OF_ROUND)
        .id();
    let enemy_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    top_libraries(&mut scenario);
    let mut runner = scenario.build();
    seed_stale_tracked_set(&mut runner, vec![saga]);

    let outcome = fire_chapter(&mut runner, saga, 4, |_, _| None);

    assert!(
        outcome.visits.is_empty(),
        "chapter V is untargeted and must raise no target prompt; visits: {:?}",
        outcome.visits
    );
    assert!(
        outcome.put_counter_all_resolved(saga),
        "reach: chapter V's counter instruction resolved; events: {:?}",
        outcome.events
    );
    assert_eq!(
        newest_tracked_set(&runner),
        Vec::<ObjectId>::new(),
        "the pump affected nothing and records an empty set"
    );
    assert_eq!(
        outcome.counter_recipients(&CounterType::Keyword(KeywordKind::Indestructible)),
        Vec::<ObjectId>::new(),
        "no indestructible counter is placed, on the Saga or anywhere else"
    );
    assert_eq!(indestructible_counters(&runner, enemy_bear), 0);
}
