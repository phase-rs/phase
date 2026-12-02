//! CR 614.1a + CR 122.6: counter-placement replacement effects — printed
//! statics scoped by actor / recipient / counter type, a player-recipient
//! clause, and until-end-of-turn replacements created by a resolving trigger or
//! activation (CR 611.2a), all through the production cast / activate /
//! trigger pipeline.
//!
//! Oracle text verbatim from `client/public/card-data.json`.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, RestrictionExpiry};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CounterMoveChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;

const GEORDI: &str = "Lt. Cmdr. Geordi La Forge";
const GEORDI_ORACLE: &str = "If you would put one or more charge counters on an artifact you control, put twice that many charge counters on that artifact instead.";
const BRAD: &str = "Brad Boimler, Eager Ensign";
const BRAD_ORACLE: &str = "Lifelink\nWhenever Brad Boimler becomes tapped, until end of turn, if one or more counters would be put on a permanent you control, that many plus one of each of those kinds of counters are put on that permanent instead.";
const PRAIRIE_DOG_ORACLE: &str = "Lifelink\nAt the beginning of your end step, if you haven't cast a spell from your hand this turn, put a +1/+1 counter on this creature.\n{4}{W}: Until end of turn, if you would put one or more +1/+1 counters on a creature you control, put that many plus one +1/+1 counters on it instead.";
const WINDING_CONSTRICTOR: &str = "Winding Constrictor";
const WINDING_CONSTRICTOR_ORACLE: &str = "If one or more counters would be put on an artifact or creature you control, that many plus one of each of those kinds of counters are put on that permanent instead.\nIf you would get one or more counters, you get that many plus one of each of those kinds of counters instead.";
const SURGE_NODE_ORACLE: &str = "This artifact enters with six charge counters on it.\n{1}, {T}, Remove a charge counter from this artifact: Put a charge counter on target artifact.";
const BATTLEGROWTH_ORACLE: &str = "Put a +1/+1 counter on target creature.";
const DJERUS_RENUNCIATION_ORACLE: &str = "Tap up to two target creatures.";
const GLIMMER_OF_GENIUS_ORACLE: &str =
    "Scry 2, then draw two cards. You get {E}{E} (two energy counters).";
const BIOSHIFT_ORACLE: &str = "Move any number of +1/+1 counters from target creature onto another target creature with the same controller.";
const HALVING_SEASON_ORACLE: &str = "If an opponent would create one or more tokens, they create half that many of each of those kinds of tokens instead, rounded down.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const VORINCLEX: &str = "Vorinclex, Monstrous Raider";
const VORINCLEX_ORACLE: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const NESTING_GROUNDS_ORACLE: &str = "{T}: Add {C}.\n{1}, {T}: Move a counter from target permanent you control onto a second target permanent. Activate only as a sorcery.";

fn charge() -> CounterType {
    CounterType::Generic("charge".to_string())
}

fn colorless(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

fn counters(runner: &GameRunner, id: ObjectId, ct: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters
        .get(ct)
        .copied()
        .unwrap_or(0)
}

/// A Surge Node with charge counters to spend; its activation is the
/// production "you put a charge counter on target artifact" event.
fn add_surge_node(scenario: &mut GameScenario) -> ObjectId {
    let node = scenario
        .add_artifact_from_oracle(P0, "Surge Node", SURGE_NODE_ORACLE)
        .id();
    scenario.with_counter(node, charge(), 6);
    node
}

fn activate_surge_node(runner: &mut GameRunner, node: ObjectId, target: ObjectId) {
    runner.activate(node, 0).target_object(target).resolve();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Surge Node's activation must resolve to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 614.1a + CR 122.6: Geordi doubles charge counters YOU put on an artifact
/// YOU control — and only charge counters, and only on your artifacts.
#[test]
fn geordi_doubles_only_charge_counters_you_put_on_your_artifacts() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, GEORDI, 3, 2, GEORDI_ORACLE);
    let node = add_surge_node(&mut scenario);
    let second_node = add_surge_node(&mut scenario);
    let my_artifact = scenario.add_artifact_from_oracle(P0, "Mind Stone", "").id();
    let their_artifact = scenario.add_artifact_from_oracle(P1, "Mind Stone", "").id();
    let my_artifact_creature = scenario
        .add_creature(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Battlegrowth", true, BATTLEGROWTH_ORACLE)
        .id();
    scenario.with_mana_pool(P0, colorless(2));
    let mut runner = scenario.build();

    // Reach guard + positive: one charge counter on my artifact becomes two.
    activate_surge_node(&mut runner, node, my_artifact);
    assert_eq!(counters(&runner, my_artifact, &charge()), 2);

    // An opponent's artifact is outside "an artifact you control".
    activate_surge_node(&mut runner, second_node, their_artifact);
    assert_eq!(counters(&runner, their_artifact, &charge()), 1);

    // A +1/+1 counter on my artifact is not a charge counter.
    runner
        .cast(growth)
        .target_object(my_artifact_creature)
        .resolve();
    assert_eq!(
        counters(&runner, my_artifact_creature, &CounterType::Plus1Plus1),
        1
    );
}

/// CR 616.1 + CR 616.1f: two counter replacements on one event — the affected
/// object's controller orders them, and the chosen order is what applies
/// (Winding Constrictor then Geordi: (1 + 1) * 2 = 4; Geordi then Winding
/// Constrictor: 1 * 2 + 1 = 3).
#[test]
fn geordi_and_winding_constrictor_apply_in_the_chosen_order() {
    for (constrictor_first, expected) in [(true, 4), (false, 3)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let geordi = scenario
            .add_creature_from_oracle(P0, GEORDI, 3, 2, GEORDI_ORACLE)
            .id();
        let constrictor = scenario
            .add_creature_from_oracle(P0, WINDING_CONSTRICTOR, 2, 3, WINDING_CONSTRICTOR_ORACLE)
            .id();
        let node = add_surge_node(&mut scenario);
        let artifact = scenario.add_artifact_from_oracle(P0, "Mind Stone", "").id();
        scenario.with_mana_pool(P0, colorless(1));
        let mut runner = scenario.build();

        runner.activate(node, 0).target_object(artifact).resolve();
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = runner.state().waiting_for.clone()
        else {
            panic!(
                "two applicable counter replacements must prompt (CR 616.1), got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0, "the affected artifact's controller chooses");
        assert_eq!(candidates.len(), 2);
        let first = if constrictor_first {
            constrictor
        } else {
            geordi
        };
        let index = candidates
            .iter()
            .position(|c| c.source_id == first)
            .expect("both sources are offered");
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose replacement");
        runner.advance_to_priority_window();
        assert_eq!(
            counters(&runner, artifact, &charge()),
            expected,
            "constrictor_first={constrictor_first}"
        );
    }
}

/// CR 122.1 + CR 614.1a: Winding Constrictor's player clause adds one to the
/// counters you get (energy), and its permanent clause still applies.
#[test]
fn winding_constrictor_adds_one_to_counters_you_get() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for i in 0..4 {
        scenario.add_spell_to_library_top(P0, &format!("Filler {i}"), true);
    }
    scenario.add_creature_from_oracle(P0, WINDING_CONSTRICTOR, 2, 3, WINDING_CONSTRICTOR_ORACLE);
    let glimmer = scenario
        .add_spell_to_hand_from_oracle(P0, "Glimmer of Genius", true, GLIMMER_OF_GENIUS_ORACLE)
        .id();
    let mut runner = scenario.build();

    let before = runner.state().players[0].energy;
    let outcome = runner.cast(glimmer).resolve();
    // CR 701.22a: "Scry 2" ran — the caster looked at two cards.
    let scry_look_count = outcome.events().iter().find_map(|event| match event {
        GameEvent::PlayerPerformedAction {
            player_id,
            action: PlayerActionKind::Scry,
            look_count,
            ..
        } if *player_id == P0 => Some(*look_count),
        _ => None,
    });
    assert_eq!(
        scry_look_count,
        Some(Some(2)),
        "Glimmer of Genius scries 2 before drawing"
    );
    // CR 121.1: "then draw two cards" ran after the scry.
    assert_eq!(outcome.hand_drawn(P0), 2, "the caster drew two cards");
    // CR 608.2c: the scry, the draw and the energy placement all complete —
    // the spell leaves the stack and priority returns.
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { player } if *player == P0),
        "Glimmer of Genius must finish resolving, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(runner.state().stack.is_empty(), "the spell left the stack");
    assert_eq!(
        runner.state().players[0].energy - before,
        3,
        "{{E}}{{E}} plus one"
    );
}

/// CR 611.2a + CR 614.1a: Brad's tap trigger creates an until-end-of-turn
/// replacement that adds one of each kind to counters put on permanents you
/// control (any kind, any permanent type), not on opponents' permanents, and
/// ends at end of turn — even though it outlives nothing on Brad himself.
#[test]
fn brad_tap_trigger_installs_until_end_of_turn_plus_one_counter_replacement() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let brad = scenario
        .add_creature_from_oracle(P0, BRAD, 2, 2, BRAD_ORACLE)
        .id();
    let mine = scenario.add_vanilla(P0, 2, 2);
    let theirs = scenario.add_vanilla(P1, 2, 2);
    let node = add_surge_node(&mut scenario);
    let artifact = scenario.add_artifact_from_oracle(P0, "Mind Stone", "").id();
    let tap = scenario
        .add_spell_to_hand_from_oracle(P0, "Djeru's Renunciation", true, DJERUS_RENUNCIATION_ORACLE)
        .id();
    let grow_mine = scenario
        .add_spell_to_hand_from_oracle(P0, "Battlegrowth", true, BATTLEGROWTH_ORACLE)
        .id();
    let grow_theirs = scenario
        .add_spell_to_hand_from_oracle(P0, "Battlegrowth", true, BATTLEGROWTH_ORACLE)
        .id();
    scenario.with_mana_pool(P0, colorless(1));
    let mut runner = scenario.build();

    // Before Brad is tapped, counters are unmodified.
    assert!(
        !runner
            .state()
            .pending_damage_replacements
            .iter()
            .any(|r| r.event == ReplacementEvent::AddCounter),
        "no counter replacement before the trigger"
    );

    runner.cast(tap).target_objects(&[brad]).resolve();
    runner.advance_to_priority_window();
    assert!(runner.state().objects[&brad].tapped, "Brad became tapped");
    assert!(runner.state().stack.is_empty(), "the tap trigger resolved");
    let installed: Vec<_> = runner
        .state()
        .pending_damage_replacements
        .iter()
        .filter(|r| r.event == ReplacementEvent::AddCounter)
        .collect();
    assert_eq!(
        installed.len(),
        1,
        "Brad's trigger installs one replacement"
    );
    assert_eq!(installed[0].expiry, Some(RestrictionExpiry::EndOfTurn));

    runner.cast(grow_mine).target_object(mine).resolve();
    assert_eq!(counters(&runner, mine, &CounterType::Plus1Plus1), 2);

    runner.cast(grow_theirs).target_object(theirs).resolve();
    assert_eq!(
        counters(&runner, theirs, &CounterType::Plus1Plus1),
        1,
        "an opponent's permanent is not a permanent you control"
    );

    activate_surge_node(&mut runner, node, artifact);
    assert_eq!(
        counters(&runner, artifact, &charge()),
        2,
        "any kind of counter, on any permanent you control"
    );

    // CR 514.2: the effect ends in the cleanup step.
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("declare no attackers");
    runner.advance_to_phase(Phase::Upkeep);
    assert_ne!(
        runner.state().active_player,
        P0,
        "the turn has passed: phase={:?} waiting={:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
    assert!(
        !runner
            .state()
            .pending_damage_replacements
            .iter()
            .any(|r| r.event == ReplacementEvent::AddCounter),
        "Brad's replacement expired at end of turn"
    );
}

/// CR 611.2a + CR 614.1a: Prairie Dog's activation creates an until-end-of-turn
/// "that many plus one" replacement for +1/+1 counters you put on creatures you
/// control — not for other counter kinds.
#[test]
fn prairie_dog_activation_adds_one_to_plus_one_counters_until_end_of_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dog = scenario
        .add_creature_from_oracle(P0, "Prairie Dog", 2, 2, PRAIRIE_DOG_ORACLE)
        .id();
    let node = add_surge_node(&mut scenario);
    let artifact = scenario.add_artifact_from_oracle(P0, "Mind Stone", "").id();
    let grow = scenario
        .add_spell_to_hand_from_oracle(P0, "Battlegrowth", true, BATTLEGROWTH_ORACLE)
        .id();
    let mut pool = colorless(5);
    pool.push(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();

    let activated = runner.state().objects[&dog]
        .abilities
        .iter()
        .position(|a| a.cost.is_some())
        .expect("Prairie Dog has an activated ability");
    assert!(
        matches!(
            *runner.state().objects[&dog].abilities[activated].effect,
            Effect::AddTargetReplacement { .. }
        ),
        "reach guard: the activation parses as a replacement install"
    );
    runner.activate(dog, activated).resolve();
    assert!(runner.state().stack.is_empty());

    runner.cast(grow).target_object(dog).resolve();
    assert_eq!(counters(&runner, dog, &CounterType::Plus1Plus1), 2);

    activate_surge_node(&mut runner, node, artifact);
    assert_eq!(
        counters(&runner, artifact, &charge()),
        1,
        "only +1/+1 counters are modified"
    );
}

/// Activates Prairie Dog's `{4}{W}` replacement install and resolves it.
fn activate_prairie_dog(runner: &mut GameRunner, dog: ObjectId) {
    let activated = runner.state().objects[&dog]
        .abilities
        .iter()
        .position(|a| a.cost.is_some())
        .expect("Prairie Dog has an activated ability");
    runner.activate(dog, activated).resolve();
    assert!(
        runner
            .state()
            .pending_damage_replacements
            .iter()
            .any(|r| r.event == ReplacementEvent::AddCounter),
        "Prairie Dog's activation installed its replacement"
    );
}

fn prairie_dog_mana() -> Vec<ManaUnit> {
    let mut pool = colorless(4);
    pool.push(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    pool
}

/// Casts Bioshift (as whoever holds priority) moving `count` +1/+1 counters
/// from `from` onto `onto`, answering its resolution-time distribution prompt,
/// and asserts the spell finished resolving.
fn bioshift(runner: &mut GameRunner, spell: ObjectId, from: ObjectId, onto: ObjectId, count: u32) {
    let caster = runner.state().objects[&spell].controller;
    runner.cast(spell).target_objects(&[from, onto]).resolve();
    let WaitingFor::MoveCountersDistribution {
        player,
        source_id,
        destinations,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Bioshift must ask how many counters to move (CR 608.2d), got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, caster, "Bioshift's controller distributes");
    assert_eq!(source_id, from);
    assert_eq!(destinations, vec![onto]);
    runner
        .act(GameAction::ChooseCounterMoveDistribution {
            selections: vec![CounterMoveChoice {
                destination_id: onto,
                counter_type: CounterType::Plus1Plus1,
                count,
            }],
        })
        .expect("move the chosen counters");
    runner.advance_to_priority_window();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Bioshift must finish resolving, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "Bioshift left the stack");
}

/// CR 122.5 + CR 608.2c + CR 614.1a: moving a counter puts it onto the second
/// object, and the moving spell's controller is the one putting it there — so
/// Prairie Dog's "if you would put one or more +1/+1 counters on a creature you
/// control" applies to counters your Bioshift moves onto your creature, exactly
/// as it does to an ordinary placement.
#[test]
fn prairie_dog_adds_one_to_counters_you_move_onto_your_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dog = scenario
        .add_creature_from_oracle(P0, "Prairie Dog", 2, 2, PRAIRIE_DOG_ORACLE)
        .id();
    let donor = scenario
        .add_creature(P0, "Donor", 2, 2)
        .with_plus_counters(3)
        .id();
    let recipient = scenario.add_vanilla(P0, 2, 2);
    let shift = scenario
        .add_spell_to_hand_from_oracle(P0, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let grow = scenario
        .add_spell_to_hand_from_oracle(P0, "Battlegrowth", true, BATTLEGROWTH_ORACLE)
        .id();
    scenario.with_mana_pool(P0, prairie_dog_mana());
    let mut runner = scenario.build();

    activate_prairie_dog(&mut runner, dog);

    // Ordinary placement: one +1/+1 counter becomes two.
    runner.cast(grow).target_object(recipient).resolve();
    assert_eq!(counters(&runner, recipient, &CounterType::Plus1Plus1), 2);

    // Moved counters: two removed from the donor, three put on the recipient.
    bioshift(&mut runner, shift, donor, recipient, 2);
    assert_eq!(
        counters(&runner, donor, &CounterType::Plus1Plus1),
        1,
        "CR 122.5: exactly the moved counters leave the donor"
    );
    assert_eq!(
        counters(&runner, recipient, &CounterType::Plus1Plus1),
        5,
        "2 already there + (2 moved + 1)"
    );
}

/// CR 608.2c + CR 614.1a: when an opponent's Bioshift moves counters between
/// your creatures, the opponent is the one putting them on — Prairie Dog's
/// "if you would put" does not apply, though the creature is yours.
#[test]
fn prairie_dog_ignores_counters_an_opponent_moves_onto_your_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dog = scenario
        .add_creature_from_oracle(P0, "Prairie Dog", 2, 2, PRAIRIE_DOG_ORACLE)
        .id();
    let donor = scenario
        .add_creature(P0, "Donor", 2, 2)
        .with_plus_counters(3)
        .id();
    let recipient = scenario.add_vanilla(P0, 2, 2);
    let their_shift = scenario
        .add_spell_to_hand_from_oracle(P1, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let grow = scenario
        .add_spell_to_hand_from_oracle(P0, "Battlegrowth", true, BATTLEGROWTH_ORACLE)
        .id();
    scenario.with_mana_pool(P0, prairie_dog_mana());
    let mut runner = scenario.build();

    activate_prairie_dog(&mut runner, dog);

    // Reach guard: the replacement is live for a placement you make.
    runner.cast(grow).target_object(recipient).resolve();
    assert_eq!(counters(&runner, recipient, &CounterType::Plus1Plus1), 2);

    pass_priority_to_opponent(&mut runner);
    bioshift(&mut runner, their_shift, donor, recipient, 2);
    assert_eq!(counters(&runner, donor, &CounterType::Plus1Plus1), 1);
    assert_eq!(
        counters(&runner, recipient, &CounterType::Plus1Plus1),
        4,
        "2 already there + 2 moved by the opponent, unmodified"
    );
}

/// CR 122.5 + CR 614.1a: Geordi doubles charge counters you move onto an
/// artifact you control with Nesting Grounds — keeping his counter-type and
/// "artifact you control" restrictions for moved counters too.
#[test]
fn geordi_doubles_charge_counters_you_move_onto_your_artifact() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, GEORDI, 3, 2, GEORDI_ORACLE);
    let grounds: Vec<ObjectId> = (0..3)
        .map(|_| {
            scenario
                .add_land_from_oracle(P0, "Nesting Grounds", NESTING_GROUNDS_ORACLE)
                .id()
        })
        .collect();
    let node = add_surge_node(&mut scenario);
    let ordinary_node = add_surge_node(&mut scenario);
    let my_artifact = scenario.add_artifact_from_oracle(P0, "Mind Stone", "").id();
    let their_artifact = scenario.add_artifact_from_oracle(P1, "Mind Stone", "").id();
    let my_artifact_creature = scenario
        .add_creature(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_plus_counters(1)
        .id();
    scenario.with_mana_pool(P0, colorless(4));
    let mut runner = scenario.build();

    let move_one = |runner: &mut GameRunner, land: ObjectId, from: ObjectId, onto: ObjectId| {
        runner
            .activate(land, 1)
            .target_objects(&[from, onto])
            .resolve();
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "Nesting Grounds' activation must finish resolving, got {:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().stack.is_empty(), "the ability resolved");
    };

    // Ordinary placement positive: one charge counter becomes two.
    activate_surge_node(&mut runner, ordinary_node, my_artifact);
    assert_eq!(counters(&runner, my_artifact, &charge()), 2);

    // A moved charge counter onto my artifact is doubled.
    move_one(&mut runner, grounds[0], node, my_artifact);
    assert_eq!(counters(&runner, node, &charge()), 5, "one counter left");
    assert_eq!(counters(&runner, my_artifact, &charge()), 4, "2 + (1 * 2)");

    // An opponent's artifact is outside "an artifact you control".
    move_one(&mut runner, grounds[1], node, their_artifact);
    assert_eq!(counters(&runner, node, &charge()), 4);
    assert_eq!(counters(&runner, their_artifact, &charge()), 1);

    // A moved +1/+1 counter is not a charge counter.
    move_one(&mut runner, grounds[2], my_artifact_creature, my_artifact);
    assert_eq!(
        counters(&runner, my_artifact_creature, &CounterType::Plus1Plus1),
        0
    );
    assert_eq!(counters(&runner, my_artifact, &CounterType::Plus1Plus1), 1);
}

/// Two creatures sharing a controller, the first carrying `donor_counters`
/// +1/+1 counters — Bioshift's "from target creature onto another target
/// creature with the same controller".
fn add_bioshift_pair(
    scenario: &mut GameScenario,
    player: PlayerId,
    donor_counters: u32,
) -> (ObjectId, ObjectId) {
    let donor = scenario
        .add_creature(player, "Donor", 2, 2)
        .with_plus_counters(donor_counters)
        .id();
    let recipient = scenario.add_vanilla(player, 2, 2);
    (donor, recipient)
}

/// Passes the active player's priority within the same step so the opponent
/// can cast an instant.
fn pass_priority_to_opponent(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("active player passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "the opponent receives priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 122.5 + CR 608.2c + CR 614.1a: Halving Season's "if an opponent would
/// put one or more counters on a permanent" reaches counters an opponent's
/// Bioshift moves (three moved, one arrives — half, rounded down), while
/// counters its controller moves are untouched.
#[test]
fn halving_season_halves_counters_an_opponent_moves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Halving Season", HALVING_SEASON_ORACLE);
    let (my_donor, my_recipient) = add_bioshift_pair(&mut scenario, P0, 3);
    let (their_donor, their_recipient) = add_bioshift_pair(&mut scenario, P1, 3);
    let my_shift = scenario
        .add_spell_to_hand_from_oracle(P0, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let their_shift = scenario
        .add_spell_to_hand_from_oracle(P1, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let mut runner = scenario.build();

    // Its controller's own move is not an opponent's placement.
    bioshift(&mut runner, my_shift, my_donor, my_recipient, 3);
    assert_eq!(counters(&runner, my_donor, &CounterType::Plus1Plus1), 0);
    assert_eq!(counters(&runner, my_recipient, &CounterType::Plus1Plus1), 3);

    pass_priority_to_opponent(&mut runner);
    bioshift(&mut runner, their_shift, their_donor, their_recipient, 3);
    assert_eq!(
        counters(&runner, their_donor, &CounterType::Plus1Plus1),
        0,
        "CR 122.5: all three moved counters leave the donor"
    );
    assert_eq!(
        counters(&runner, their_recipient, &CounterType::Plus1Plus1),
        1,
        "half of three, rounded down"
    );
}

/// CR 122.5 + CR 608.2c + CR 614.1a: Vorinclex names no card type, so it
/// reaches counters moved onto any permanent on the battlefield — doubling
/// counters you move and halving counters an opponent moves.
#[test]
fn vorinclex_doubles_counters_you_move_and_halves_counters_an_opponent_moves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, VORINCLEX, 6, 6, VORINCLEX_ORACLE);
    let (my_donor, my_recipient) = add_bioshift_pair(&mut scenario, P0, 3);
    let (their_donor, their_recipient) = add_bioshift_pair(&mut scenario, P1, 3);
    let my_shift = scenario
        .add_spell_to_hand_from_oracle(P0, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let their_shift = scenario
        .add_spell_to_hand_from_oracle(P1, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let mut runner = scenario.build();

    bioshift(&mut runner, my_shift, my_donor, my_recipient, 2);
    assert_eq!(counters(&runner, my_donor, &CounterType::Plus1Plus1), 1);
    assert_eq!(
        counters(&runner, my_recipient, &CounterType::Plus1Plus1),
        4,
        "two moved, twice that many put on"
    );

    pass_priority_to_opponent(&mut runner);
    bioshift(&mut runner, their_shift, their_donor, their_recipient, 3);
    assert_eq!(counters(&runner, their_donor, &CounterType::Plus1Plus1), 0);
    assert_eq!(
        counters(&runner, their_recipient, &CounterType::Plus1Plus1),
        1,
        "half of three, rounded down"
    );
}

const MELIRAS_KEEPERS_ORACLE: &str = "This creature can't have counters put on it.";

/// CR 122.5 + CR 614.6: an opponent's otherwise legal one-counter Bioshift under
/// Halving Season is modified to "remove one, put half of one (rounded down) —
/// zero"; the modified event still happens, so the counter leaves the donor and
/// none arrives. A move onto a creature that can't have counters put on it
/// (Melira's Keepers) is impossible from the start and removes nothing.
#[test]
fn halving_a_moved_counter_to_zero_still_removes_it_from_the_donor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Halving Season", HALVING_SEASON_ORACLE);
    let (their_donor, their_recipient) = add_bioshift_pair(&mut scenario, P1, 2);
    let keepers = scenario
        .add_creature_from_oracle(P1, "Melira's Keepers", 4, 4, MELIRAS_KEEPERS_ORACLE)
        .id();
    let halved_shift = scenario
        .add_spell_to_hand_from_oracle(P1, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let prohibited_shift = scenario
        .add_spell_to_hand_from_oracle(P1, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let mut runner = scenario.build();

    pass_priority_to_opponent(&mut runner);
    bioshift(&mut runner, halved_shift, their_donor, their_recipient, 1);
    assert_eq!(
        counters(&runner, their_donor, &CounterType::Plus1Plus1),
        1,
        "CR 614.6: the modified move still removes the one counter"
    );
    assert_eq!(
        counters(&runner, their_recipient, &CounterType::Plus1Plus1),
        0,
        "half of one, rounded down"
    );

    pass_priority_to_opponent(&mut runner);
    bioshift(&mut runner, prohibited_shift, their_donor, keepers, 1);
    assert_eq!(
        counters(&runner, their_donor, &CounterType::Plus1Plus1),
        1,
        "CR 122.5: a move whose placement is prohibited removes nothing"
    );
    assert_eq!(counters(&runner, keepers, &CounterType::Plus1Plus1), 0);
}

/// CR 102.3 + CR 614.1a: in Two-Headed Giant (P0 and P1 against P2 and P3) a
/// teammate is not an opponent, so P1's Vorinclex leaves counters P0 moves, and
/// counters P0 gets, as they are. It still halves counters an opposing player
/// moves.
#[test]
fn vorinclex_halves_an_opposing_teams_counters_but_not_a_teammates() {
    const P2: PlayerId = PlayerId(2);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 10657);
    scenario.at_phase(Phase::PreCombatMain);
    for i in 0..4 {
        scenario.add_spell_to_library_top(P0, &format!("Filler {i}"), true);
    }
    scenario.add_creature_from_oracle(P1, VORINCLEX, 6, 6, VORINCLEX_ORACLE);
    let (team_donor, team_recipient) = add_bioshift_pair(&mut scenario, P0, 1);
    let (their_donor, their_recipient) = add_bioshift_pair(&mut scenario, P2, 3);
    let team_shift = scenario
        .add_spell_to_hand_from_oracle(P0, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let glimmer = scenario
        .add_spell_to_hand_from_oracle(P0, "Glimmer of Genius", true, GLIMMER_OF_GENIUS_ORACLE)
        .id();
    let their_shift = scenario
        .add_spell_to_hand_from_oracle(P2, "Bioshift", true, BIOSHIFT_ORACLE)
        .id();
    let mut runner = scenario.build();

    bioshift(&mut runner, team_shift, team_donor, team_recipient, 1);
    assert_eq!(counters(&runner, team_donor, &CounterType::Plus1Plus1), 0);
    assert_eq!(
        counters(&runner, team_recipient, &CounterType::Plus1Plus1),
        1,
        "the teammate's one moved counter arrives"
    );

    let before = runner.state().players[0].energy;
    let outcome = runner.cast(glimmer).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Glimmer of Genius must finish resolving, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().players[0].energy - before,
        2,
        "the teammate gets both energy counters"
    );

    runner
        .pass_holding_team()
        .expect("the active team passes priority");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "the opposing team receives priority, got {:?}",
        runner.state().waiting_for
    );
    bioshift(&mut runner, their_shift, their_donor, their_recipient, 3);
    assert_eq!(counters(&runner, their_donor, &CounterType::Plus1Plus1), 0);
    assert_eq!(
        counters(&runner, their_recipient, &CounterType::Plus1Plus1),
        1,
        "half of three, rounded down"
    );
}
