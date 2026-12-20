//! CR 614.12 + CR 110.1: a replacement condition checked for a permanent
//! entering the battlefield reads the battlefield as it was BEFORE the
//! simultaneous entry. A card entering in the same event is not yet a permanent,
//! so "enters tapped unless you control …" (check lands, fast lands) and
//! "if you control …, this creature enters with …" (Dust Animus) never count a
//! co-arriving card, whatever order the mass move delivers its members in
//! (issue #9509; cf. the Ascendant Packleader ruling, "the replacement effect
//! won't see that permanent").
//!
//! `ChangeZoneAll` gathers its members from an unordered object map, so each
//! co-entry case runs over several exile paddings that shift object ids and
//! therefore delivery order; the assertions must hold for every ordering.

use engine::game::object_reads::Reader;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DUST_ANIMUS: &str = "Flying\nIf you control five or more untapped lands, this creature \
                           enters with two +1/+1 counters and a lifelink counter on it.";

const LIVING_DEATH: &str = "Each player exiles all creature cards from their graveyard, then \
                            sacrifices all creatures they control, then puts all cards they \
                            exiled this way onto the battlefield.";

const HINTERLAND_HARBOR: &str =
    "This land enters tapped unless you control a Forest or an Island.\n{T}: Add {G} or {U}.";

const SPIREBLUFF_CANAL: &str =
    "This land enters tapped unless you control two or fewer other lands.\n{T}: Add {U} or {R}.";

/// The Mending of Dominaria's chapter III first clause, cast as a sorcery (the
/// "… tapped" printings, Splendid Reclamation, would mask the check land).
const RETURN_ALL_LANDS: &str = "Return all land cards from your graveyard to the battlefield.";

const BREEDING_POOL: &str =
    "({T}: Add {G} or {U}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.";

/// Lord Windgrace's −3, verbatim, cast as a sorcery.
const RETURN_TWO_LANDS: &str =
    "Return up to two target land cards from your graveyard to the battlefield.";

const GENESIS_ULTIMATUM: &str = "Look at the top five cards of your library. Put any number of \
                                 permanent cards from among them onto the battlefield and the \
                                 rest into your hand. Exile Genesis Ultimatum.";

/// Liliana, Death Wielder's −10, verbatim, cast as a sorcery.
const RETURN_ALL_CREATURES: &str =
    "Return all creature cards from your graveyard to the battlefield.";

/// Id paddings: each shifts every staged object's id, so the unordered mass
/// move delivers its members in a different order.
const PADDINGS: std::ops::Range<usize> = 0..8;

fn pool(colored: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    colored
        .iter()
        .flat_map(|(k, n)| vec![ManaUnit::new(*k, ObjectId(0), false, vec![]); *n])
        .collect()
}

/// Position of `id` in the battlefield's entry order.
fn entry_position(outcome: &CastOutcome, id: ObjectId) -> usize {
    outcome
        .state()
        .battlefield
        .iter()
        .position(|bf| *bf == id)
        .expect("object entered the battlefield")
}

fn pad(scenario: &mut GameScenario, padding: usize) {
    for i in 0..padding {
        scenario.add_creature_to_exile(P0, &format!("Pad {i}"), 1, 1);
    }
}

// ---------------------------------------------------------------------------
// "Enters tapped unless you control a Forest or an Island" (check land).
// ---------------------------------------------------------------------------

struct LandReturn {
    outcome: CastOutcome,
    gated: ObjectId,
    co_arrivers: Vec<ObjectId>,
}

/// Return all land cards from P0's graveyard: the gated land plus
/// `co_arriving_forests` basic Forest cards, with `forests_on_battlefield`
/// Forests already controlled.
fn mass_land_return(
    padding: usize,
    gated_name: &str,
    gated_text: &str,
    co_arriving_forests: usize,
    forests_on_battlefield: usize,
) -> LandReturn {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    pad(&mut scenario, padding);
    let co_arrivers = (0..co_arriving_forests)
        .map(|_| {
            scenario
                .add_land_to_graveyard(P0, "Forest")
                .with_subtypes(vec!["Forest"])
                .id()
        })
        .collect();
    let gated = scenario
        .add_land_to_graveyard(P0, gated_name)
        .from_oracle_text(gated_text)
        .id();
    for _ in 0..forests_on_battlefield {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mass Land Return", false, RETURN_ALL_LANDS)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    scenario.with_mana_pool(P0, pool(&[(ManaType::Colorless, 1)]));
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();
    LandReturn {
        outcome,
        gated,
        co_arrivers,
    }
}

fn assert_all_returned(run: &LandReturn) {
    assert_eq!(run.outcome.zone_of(run.gated), Zone::Battlefield);
    for id in &run.co_arrivers {
        assert_eq!(run.outcome.zone_of(*id), Zone::Battlefield);
    }
}

#[test]
fn check_land_returned_alone_enters_tapped() {
    let run = mass_land_return(0, "Hinterland Harbor", HINTERLAND_HARBOR, 0, 0);
    assert_all_returned(&run);
    assert!(run.outcome.state().objects[&run.gated].tapped);
}

#[test]
fn check_land_sees_a_forest_already_on_the_battlefield() {
    let run = mass_land_return(0, "Hinterland Harbor", HINTERLAND_HARBOR, 0, 1);
    assert_all_returned(&run);
    assert!(!run.outcome.state().objects[&run.gated].tapped);
}

/// CR 614.12 + CR 110.1: a Forest returned in the same event is not yet a
/// permanent its controller controls, so the check land enters tapped in every
/// delivery order — including those that move the Forest first.
#[test]
fn check_land_ignores_a_co_arriving_forest_in_every_order() {
    let mut forest_first_seen = false;
    for padding in PADDINGS {
        let run = mass_land_return(padding, "Hinterland Harbor", HINTERLAND_HARBOR, 1, 0);
        assert_all_returned(&run);
        forest_first_seen |= entry_position(&run.outcome, run.co_arrivers[0])
            < entry_position(&run.outcome, run.gated);
        assert!(
            run.outcome.state().objects[&run.gated].tapped,
            "padding={padding}: a co-arriving Forest must not untap the check land"
        );
    }
    assert!(
        forest_first_seen,
        "reach: some padding must deliver the Forest before the check land"
    );
}

/// CR 614.12 + CR 110.1: the fast-land direction of the same rule — three lands
/// returned alongside it are not "other lands you control" yet, so with none
/// already controlled it enters untapped in every delivery order.
#[test]
fn fast_land_ignores_co_arriving_lands_in_every_order() {
    let mut lands_first_seen = false;
    for padding in PADDINGS {
        let run = mass_land_return(padding, "Spirebluff Canal", SPIREBLUFF_CANAL, 3, 0);
        assert_all_returned(&run);
        let gated_at = entry_position(&run.outcome, run.gated);
        lands_first_seen |= run
            .co_arrivers
            .iter()
            .all(|id| entry_position(&run.outcome, *id) < gated_at);
        assert!(
            !run.outcome.state().objects[&run.gated].tapped,
            "padding={padding}: co-arriving lands must not tap the fast land"
        );
    }
    assert!(
        lands_first_seen,
        "reach: some padding must deliver all three lands before the fast land"
    );
}

#[test]
fn fast_land_counts_lands_already_on_the_battlefield() {
    let run = mass_land_return(0, "Spirebluff Canal", SPIREBLUFF_CANAL, 0, 3);
    assert_all_returned(&run);
    assert!(run.outcome.state().objects[&run.gated].tapped);
}

// ---------------------------------------------------------------------------
// "If you control five or more untapped lands, this creature enters with …"
// (Dust Animus) — through a plain mass return and through Living Death.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum CreatureReturn {
    Plain,
    LivingDeath,
}

/// Return Dust Animus with `co_arriving_arbors` Dryad Arbor cards (Land
/// Creature — Forest Dryad), with `plains_on_battlefield` untapped Plains
/// already controlled.
fn dust_animus_return(
    padding: usize,
    via: CreatureReturn,
    co_arriving_arbors: usize,
    plains_on_battlefield: usize,
) -> (CastOutcome, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    pad(&mut scenario, padding);
    let arbors: Vec<ObjectId> = (0..co_arriving_arbors)
        .map(|_| {
            scenario
                .add_creature_to_graveyard(P0, "Dryad Arbor", 1, 1)
                .with_subtypes(vec!["Forest", "Dryad"])
                .id()
        })
        .collect();
    let animus = scenario
        .add_creature_to_graveyard(P0, "Dust Animus", 1, 1)
        .from_oracle_text(DUST_ANIMUS)
        .id();
    for _ in 0..plains_on_battlefield {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let spell = match via {
        CreatureReturn::Plain => scenario
            .add_spell_to_hand_from_oracle(P0, "Mass Creature Return", false, RETURN_ALL_CREATURES)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![],
            })
            .id(),
        CreatureReturn::LivingDeath => scenario
            .add_spell_to_hand_from_oracle(P0, "Living Death", false, LIVING_DEATH)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![],
            })
            .id(),
    };
    scenario.with_mana_pool(P0, pool(&[(ManaType::Colorless, 1)]));
    let mut runner = scenario.build();
    for arbor in &arbors {
        let obj = runner.state_mut().objects.get_mut(arbor).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.base_card_types = obj.card_types.clone();
    }
    let outcome = runner.cast(spell).resolve();
    (outcome, animus, arbors)
}

fn lifelink_counters(outcome: &CastOutcome, id: ObjectId) -> u32 {
    outcome.counters(id, CounterType::Keyword(KeywordKind::Lifelink))
}

#[test]
fn dust_animus_controls_alone_and_with_lands_already_controlled() {
    for via in [CreatureReturn::Plain, CreatureReturn::LivingDeath] {
        let (alone, animus, _) = dust_animus_return(0, via, 0, 0);
        assert_eq!(alone.zone_of(animus), Zone::Battlefield);
        alone.assert_counters(animus, CounterType::Plus1Plus1, 0);
        assert_eq!(lifelink_counters(&alone, animus), 0);

        let (gated, animus, _) = dust_animus_return(0, via, 0, 5);
        assert_eq!(gated.zone_of(animus), Zone::Battlefield);
        gated.assert_counters(animus, CounterType::Plus1Plus1, 2);
        assert_eq!(lifelink_counters(&gated, animus), 1);
    }
}

/// CR 614.12 + CR 110.1: six Dryad Arbors returned with Dust Animus are not yet
/// untapped lands its controller controls, so it never gets its counters —
/// including orders that deliver every Arbor first.
#[test]
fn dust_animus_ignores_co_arriving_lands_in_every_order() {
    for via in [CreatureReturn::Plain, CreatureReturn::LivingDeath] {
        let mut arbors_first_seen = false;
        for padding in PADDINGS {
            let (outcome, animus, arbors) = dust_animus_return(padding, via, 6, 0);
            assert_eq!(outcome.zone_of(animus), Zone::Battlefield);
            for arbor in &arbors {
                assert_eq!(outcome.zone_of(*arbor), Zone::Battlefield);
            }
            let animus_at = entry_position(&outcome, animus);
            arbors_first_seen |= arbors
                .iter()
                .filter(|id| entry_position(&outcome, **id) < animus_at)
                .count()
                >= 5;
            assert_eq!(
                outcome.counters(animus, CounterType::Plus1Plus1),
                0,
                "padding={padding}: co-arriving lands must not grant +1/+1 counters"
            );
            assert_eq!(
                lifelink_counters(&outcome, animus),
                0,
                "padding={padding}: co-arriving lands must not grant a lifelink counter"
            );
        }
        assert!(
            arbors_first_seen,
            "reach: some padding must deliver five or more Arbors before Dust Animus"
        );
    }
}

// ---------------------------------------------------------------------------
// The same rule on the other simultaneous-entry paths: a targeted
// multi-object return, and a Dig ("put any number … onto the battlefield")
// whose kept cards enter together — including a batch paused mid-delivery by
// a shock land's entry choice.
// ---------------------------------------------------------------------------

/// CR 614.12 + CR 110.1: two targets returned by one instruction enter
/// together, in either target order.
#[test]
fn check_land_ignores_a_co_arriving_forest_returned_by_targets() {
    for forest_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario
            .add_land_to_graveyard(P0, "Forest")
            .with_subtypes(vec!["Forest"])
            .id();
        let harbor = scenario
            .add_land_to_graveyard(P0, "Hinterland Harbor")
            .from_oracle_text(HINTERLAND_HARBOR)
            .id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Return Two Lands", false, RETURN_TWO_LANDS)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![],
            })
            .id();
        scenario.with_mana_pool(P0, pool(&[(ManaType::Colorless, 1)]));
        let mut runner = scenario.build();
        let targets = if forest_first {
            [forest, harbor]
        } else {
            [harbor, forest]
        };
        let outcome = runner.cast(spell).target_objects(&targets).resolve();
        assert_eq!(outcome.zone_of(forest), Zone::Battlefield);
        assert_eq!(outcome.zone_of(harbor), Zone::Battlefield);
        assert!(
            outcome.state().objects[&harbor].tapped,
            "forest_first={forest_first}: a co-arriving Forest must not untap the check land"
        );
    }
}

/// Cast Genesis Ultimatum with `kept` on top of P0's library (in that order)
/// and keep all of them, in that order. A shock land's entry choice is
/// answered with its first option. Returns whether the batch paused.
fn genesis_ultimatum_keep(
    mut runner: GameRunner,
    spell: ObjectId,
    kept: &[ObjectId],
) -> (GameRunner, bool) {
    for id in kept.iter().copied().rev() {
        let state = runner.state_mut();
        let player = state.players.iter_mut().find(|p| p.id == P0).unwrap();
        player.graveyard.retain(|&o| o != id);
        player.library.push_front(id);
        state.objects.get_mut(&id).unwrap().zone = Zone::Library;
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("free cast must be accepted");
    let mut paused = false;
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { cards, .. } => {
                assert!(kept.iter().all(|id| cards.contains(id)));
                runner
                    .act(GameAction::SelectCards {
                        cards: kept.to_vec(),
                    })
                    .expect("keeping every permanent must be accepted");
            }
            WaitingFor::ReplacementChoice { .. } => {
                paused = true;
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("answering the shock land's entry choice");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    (runner, paused)
}

/// CR 614.12 + CR 110.1 + CR 614.12a: cards a Dig puts onto the battlefield
/// together enter simultaneously, so the check land never sees the kept Forest
/// — in either keep order, and when a shock land's entry choice pauses the
/// batch between them.
#[test]
fn check_land_ignores_a_co_arriving_forest_kept_by_a_dig() {
    for (forest_first, with_shock_land) in
        [(true, false), (false, false), (true, true), (false, true)]
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario
            .add_land_to_graveyard(P0, "Forest")
            .with_subtypes(vec!["Forest"])
            .id();
        let harbor = scenario
            .add_land_to_graveyard(P0, "Hinterland Harbor")
            .from_oracle_text(HINTERLAND_HARBOR)
            .id();
        let shock = scenario
            .add_land_to_graveyard(P0, "Breeding Pool")
            .with_subtypes(vec!["Forest", "Island"])
            .from_oracle_text(BREEDING_POOL)
            .id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
            .with_mana_cost(ManaCost::default())
            .id();
        let runner = scenario.build();
        let mut kept = if forest_first {
            vec![forest, harbor]
        } else {
            vec![harbor, forest]
        };
        if with_shock_land {
            kept.insert(1, shock);
        }
        let (runner, paused) = genesis_ultimatum_keep(runner, spell, &kept);
        let label = format!("forest_first={forest_first} with_shock_land={with_shock_land}");
        assert_eq!(
            paused, with_shock_land,
            "{label}: the shock land pauses the batch"
        );
        for id in &kept {
            assert_eq!(
                runner.state().objects[id].zone,
                Zone::Battlefield,
                "{label}"
            );
        }
        assert!(
            runner.state().objects[&harbor].tapped,
            "{label}: co-arriving Forests must not untap the check land"
        );
    }
}

/// Positive control for the Dig path: a Forest already on the battlefield is
/// still seen when the check land is kept alongside another card.
#[test]
fn check_land_kept_by_a_dig_sees_a_forest_already_on_the_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Green);
    let plains = scenario
        .add_land_to_graveyard(P0, "Plains")
        .with_subtypes(vec!["Plains"])
        .id();
    let harbor = scenario
        .add_land_to_graveyard(P0, "Hinterland Harbor")
        .from_oracle_text(HINTERLAND_HARBOR)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
        .with_mana_cost(ManaCost::default())
        .id();
    let runner = scenario.build();
    let (runner, _) = genesis_ultimatum_keep(runner, spell, &[plains, harbor]);
    assert_eq!(runner.state().objects[&harbor].zone, Zone::Battlefield);
    assert!(!runner.state().objects[&harbor].tapped);
}

/// CR 614.12 + CR 110.1: the quantity-gated form on the Dig path — five Dryad
/// Arbors kept ahead of Dust Animus are not yet untapped lands its controller
/// controls.
#[test]
fn dust_animus_ignores_co_arriving_lands_kept_by_a_dig() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let arbors: Vec<ObjectId> = (0..4)
        .map(|_| {
            scenario
                .add_creature_to_graveyard(P0, "Dryad Arbor", 1, 1)
                .with_subtypes(vec!["Forest", "Dryad"])
                .id()
        })
        .collect();
    let animus = scenario
        .add_creature_to_graveyard(P0, "Dust Animus", 1, 1)
        .from_oracle_text(DUST_ANIMUS)
        .id();
    // One untapped land already controlled: with the four kept Arbors that
    // would make five if co-arrivers were (wrongly) counted.
    scenario.add_basic_land(P0, ManaColor::White);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Genesis Ultimatum", false, GENESIS_ULTIMATUM)
        .with_mana_cost(ManaCost::default())
        .id();
    let mut runner = scenario.build();
    for arbor in &arbors {
        let obj = runner.state_mut().objects.get_mut(arbor).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.base_card_types = obj.card_types.clone();
    }
    let mut kept = arbors.clone();
    kept.push(animus);
    let (runner, _) = genesis_ultimatum_keep(runner, spell, &kept);
    for id in &kept {
        assert_eq!(runner.state().objects[id].zone, Zone::Battlefield);
    }
    let counters = |kind: CounterType| {
        runner.state().objects[&animus]
            .counters(Reader::Outside)
            .get(&kind)
            .copied()
            .unwrap_or(0)
    };
    assert_eq!(counters(CounterType::Plus1Plus1), 0);
    assert_eq!(counters(CounterType::Keyword(KeywordKind::Lifelink)), 0);
}
