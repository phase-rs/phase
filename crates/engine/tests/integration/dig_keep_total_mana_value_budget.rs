//! A dig keep with a printed whole-set budget, end to end (issue #11992):
//! Ao, the Dawn Sky's dies-trigger modes and Michelangelo's Technique.
//!
//! CR 701.20e: "Look at the top N cards of your library" is a private look.
//! CR 608.2d: the kept cards are a resolution-time choice of a subset of the
//! looked-at cards, and the printed "with total mana value N or less"
//! constrains the chosen set as a whole.
//! CR 202.3 + CR 202.3e: the budget sums the chosen cards' mana values; in the
//! library an {X} in a mana cost counts as 0.
//! CR 700.2: Ao's dies trigger is modal; its second mode puts two +1/+1
//! counters on each permanent its controller controls that's a creature or
//! Vehicle.
//!
//! Every row drives the real pipeline: Murder destroys Ao so its dies trigger
//! fires and its mode is chosen as it goes on the stack, or Michelangelo's
//! Technique is cast from hand. Each row ends at `WaitingFor::Priority` with
//! an empty stack.

use engine::game::object_reads::Reader;
use std::collections::{HashMap, HashSet};

use engine::ai_support::legal_actions;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{ChooseFromZoneConstraint, Comparator};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    AggregateComparator, InteractionAggregateFunction, InteractionObjectProperty,
    InteractionOpportunityResponse, InteractionResponseSpec, InteractionSessionId,
    SelectionConstraint,
};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const AO: &str = "Flying, vigilance\nWhen Ao dies, choose one —\n• Look at the top seven cards of your library. Put any number of nonland permanent cards with total mana value 4 or less from among them onto the battlefield. Put the rest on the bottom of your library in a random order.\n• Put two +1/+1 counters on each permanent you control that's a creature or Vehicle.";
const MICHELANGELO: &str = "Sneak {3}{G} (You may cast this spell for {3}{G} if you also return an unblocked attacker you control to hand during the declare blockers step.)\nLook at the top eight cards of your library. Put up to two creature cards with total mana value 6 or less from among them onto the battlefield and the rest on the bottom of your library in a random order.";
const MURDER: &str = "Destroy target creature.";
const SMUGGLERS_COPTER: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";

const AO_MODE_DIG: usize = 0;
const AO_MODE_COUNTERS: usize = 1;

fn mana(color: ManaType, amount: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(0), false, vec![]); amount]
}

fn add_ao(scenario: &mut GameScenario, owner: PlayerId, controller: PlayerId) -> ObjectId {
    let mut ao = scenario.add_creature_from_oracle(owner, "Ao, the Dawn Sky", 5, 4, AO);
    ao.with_subtypes(vec!["Dragon", "Spirit"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::White],
            generic: 3,
        })
        .controlled_by(controller);
    ao.id()
}

/// Murder in P0's hand with {B}{B}{B} floating, enough to cast it.
fn add_murder(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(P0, mana(ManaType::Black, 3));
    let mut murder = scenario.add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER);
    murder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        generic: 1,
    });
    murder.id()
}

fn library_creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: ManaCost,
) -> ObjectId {
    let mut card = scenario.add_creature_to_library_top(player, name, 1, 1);
    card.with_mana_cost(cost);
    card.id()
}

fn library_artifact(scenario: &mut GameScenario, name: &str, cost: ManaCost) -> ObjectId {
    let mut card = scenario.add_creature_to_library_top(P0, name, 0, 0);
    card.as_artifact().with_mana_cost(cost);
    card.id()
}

fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn on_battlefield_under(runner: &GameRunner, id: ObjectId, controller: PlayerId) -> bool {
    let object = &runner.state().objects[&id];
    object.zone == Zone::Battlefield && object.controller == controller
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Pass priority until the stack is empty, then assert the completion boundary.
fn settle(runner: &mut GameRunner) {
    for _ in 0..20 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {}",
        runner.state().waiting_for.variant_name()
    );
    assert!(runner.state().stack.is_empty(), "the stack drains");
}

/// Murder destroys Ao (CR 700.4); its dies trigger looks back (CR 603.6c +
/// CR 603.10a) and its mode is chosen as it goes on the stack (CR 700.2b +
/// CR 603.3c). Returns the player who chose the mode. Stops at the first
/// `DigChoice`, or settles when the trigger resolves without one.
fn kill_ao_and_choose_mode(
    runner: &mut GameRunner,
    murder: ObjectId,
    ao: ObjectId,
    mode: usize,
) -> PlayerId {
    runner.cast(murder).target_objects(&[ao]).resolve();
    let mut chooser = None;
    for _ in 0..50 {
        let waiting_for = runner.state().waiting_for.clone();
        if let WaitingFor::AbilityModeChoice {
            player,
            unavailable_modes,
            ..
        } = &waiting_for
        {
            assert!(
                unavailable_modes.is_empty(),
                "both of Ao's modes are choosable: {unavailable_modes:?}"
            );
            chooser = Some(*player);
            runner
                .act(GameAction::SelectModes {
                    indices: vec![mode],
                })
                .expect("select Ao's mode");
            continue;
        }
        if matches!(waiting_for, WaitingFor::DigChoice { .. }) {
            break;
        }
        let WaitingFor::Priority { .. } = waiting_for else {
            panic!(
                "unexpected prompt while resolving Ao's trigger: {}",
                waiting_for.variant_name()
            );
        };
        if runner.state().stack.is_empty() {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    chooser.expect("Ao's dies trigger asked for a mode")
}

/// The Select response's selection constraint P0's client is shown at the
/// current prompt.
fn select_projection(runner: &GameRunner) -> SelectionConstraint {
    let mut state = runner.state().clone();
    bind_interaction_authority(&mut state, InteractionSessionId("dig-budget".to_string()))
        .expect("valid interaction authority binding");
    let filtered = filter_state_for_viewer(&state, P0);
    let view = derive_viewer_interaction(&state, &filtered, P0);
    view.opportunities
        .iter()
        .find_map(|opportunity| {
            if let InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Select { constraint, .. },
                ..
            } = &opportunity.response
            {
                Some(constraint.clone())
            } else {
                None
            }
        })
        .expect("the dig prompt publishes a Select response")
}

fn id_set(ids: &[ObjectId]) -> HashSet<ObjectId> {
    ids.iter().copied().collect()
}

/// Ao's mode-1 fixture: P0 controls Ao; P0's library, top to bottom, is MV1
/// creature, MV3 noncreature artifact, MV2 creature, MV5 creature, MV0
/// creature, a land, a {1} instant, then two fillers.
struct AoDigFixture {
    runner: GameRunner,
    murder: ObjectId,
    ao: ObjectId,
    mv1: ObjectId,
    mv3_artifact: ObjectId,
    mv2: ObjectId,
    mv5: ObjectId,
    mv0: ObjectId,
    land: ObjectId,
    instant: ObjectId,
    fillers: Vec<ObjectId>,
}

fn ao_dig_fixture() -> AoDigFixture {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ao = add_ao(&mut scenario, P0, P0);
    let murder = add_murder(&mut scenario);
    let filler_bottom = scenario.add_card_to_library_top(P0, "Filler Bottom");
    let filler_top = scenario.add_card_to_library_top(P0, "Filler Top");
    let instant = {
        let mut card = scenario.add_spell_to_library_top(P0, "One-Mana Instant", true);
        card.with_mana_cost(ManaCost::generic(1));
        card.id()
    };
    let land = scenario.add_land_to_library_top(P0, "Library Land").id();
    let mv0 = library_creature(&mut scenario, P0, "MV0 Creature", ManaCost::generic(0));
    let mv5 = library_creature(&mut scenario, P0, "MV5 Creature", ManaCost::generic(5));
    let mv2 = library_creature(&mut scenario, P0, "MV2 Creature", ManaCost::generic(2));
    let mv3_artifact = library_artifact(&mut scenario, "MV3 Artifact", ManaCost::generic(3));
    let mv1 = library_creature(&mut scenario, P0, "MV1 Creature", ManaCost::generic(1));
    AoDigFixture {
        runner: scenario.build(),
        murder,
        ao,
        mv1,
        mv3_artifact,
        mv2,
        mv5,
        mv0,
        land,
        instant,
        fillers: vec![filler_top, filler_bottom],
    }
}

/// Reach Ao's mode-1 `DigChoice` and assert its shape.
fn reach_ao_dig_prompt(fixture: &mut AoDigFixture) {
    let chooser =
        kill_ao_and_choose_mode(&mut fixture.runner, fixture.murder, fixture.ao, AO_MODE_DIG);
    assert_eq!(chooser, P0);
    let WaitingFor::DigChoice {
        player,
        cards,
        keep_count,
        up_to,
        selectable_cards,
        constraint,
        ..
    } = &fixture.runner.state().waiting_for
    else {
        panic!(
            "Ao's dig mode reaches a DigChoice, got {}",
            fixture.runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*keep_count, 5);
    assert!(*up_to);
    assert_eq!(cards.len(), 7);
    assert_eq!(
        id_set(selectable_cards),
        id_set(&[
            fixture.mv1,
            fixture.mv3_artifact,
            fixture.mv2,
            fixture.mv5,
            fixture.mv0
        ]),
        "only the nonland permanent cards are selectable; the land and the instant are not"
    );
    assert_eq!(
        *constraint,
        Some(ChooseFromZoneConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 4,
        })
    );
}

/// R1: Ao's mode 1 refuses a set whose mana values total more than 4 and
/// leaves the prompt and the library untouched, then accepts a set totalling
/// exactly 4.
#[test]
fn ao_dig_mode_enforces_the_total_mana_value_budget() {
    let mut fixture = ao_dig_fixture();
    reach_ao_dig_prompt(&mut fixture);
    assert_eq!(
        select_projection(&fixture.runner),
        SelectionConstraint::Aggregate {
            function: InteractionAggregateFunction::Sum,
            property: InteractionObjectProperty::ManaValue,
            comparator: AggregateComparator::AtMost,
            amount: 4,
        },
        "an any-number keep projects its budget as a mana value sum"
    );

    let prompt = fixture.runner.state().waiting_for.clone();
    let library_before = library(&fixture.runner, P0);
    assert!(
        fixture
            .runner
            .act(GameAction::SelectCards {
                cards: vec![fixture.mv3_artifact, fixture.mv2],
            })
            .is_err(),
        "3 + 2 exceeds the budget of 4"
    );
    assert!(
        fixture
            .runner
            .act(GameAction::SelectCards {
                cards: vec![fixture.mv5],
            })
            .is_err(),
        "a single card of mana value 5 exceeds the budget of 4"
    );
    assert_eq!(fixture.runner.state().waiting_for, prompt);
    assert_eq!(library(&fixture.runner, P0), library_before);

    fixture
        .runner
        .act(GameAction::SelectCards {
            cards: vec![fixture.mv1, fixture.mv3_artifact, fixture.mv0],
        })
        .expect("1 + 3 + 0 is within the budget of 4");
    for kept in [fixture.mv1, fixture.mv3_artifact, fixture.mv0] {
        assert!(on_battlefield_under(&fixture.runner, kept, P0));
    }
    let library_after = library(&fixture.runner, P0);
    assert_eq!(library_after[..2], fixture.fillers[..]);
    assert_eq!(
        id_set(&library_after[2..]),
        id_set(&[fixture.mv2, fixture.mv5, fixture.land, fixture.instant]),
        "the rest goes to the bottom, beneath the fillers"
    );
    settle(&mut fixture.runner);
}

/// R2: keeping nothing is a legal choice for "any number" (CR 107.1c).
#[test]
fn ao_dig_mode_accepts_the_empty_keep() {
    let mut fixture = ao_dig_fixture();
    reach_ao_dig_prompt(&mut fixture);
    fixture
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("keeping no cards is legal");
    let library_after = library(&fixture.runner, P0);
    assert_eq!(library_after[..2], fixture.fillers[..]);
    assert_eq!(
        id_set(&library_after[2..]),
        id_set(&[
            fixture.mv1,
            fixture.mv3_artifact,
            fixture.mv2,
            fixture.mv5,
            fixture.mv0,
            fixture.land,
            fixture.instant
        ]),
        "all seven looked-at cards go to the bottom, beneath the fillers"
    );
    settle(&mut fixture.runner);
}

/// R3: Ao owned by P1 and controlled by P0. The trigger's controller is P0
/// (CR 603.3a), so "your library" is P0's and the kept card enters under P0
/// (CR 109.5 + CR 110.2).
#[test]
fn stolen_ao_digs_its_controllers_library() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ao = add_ao(&mut scenario, P1, P0);
    let murder = add_murder(&mut scenario);
    let p1_card = library_creature(
        &mut scenario,
        P1,
        "P1 Library Creature",
        ManaCost::generic(1),
    );
    let p0_card = library_creature(
        &mut scenario,
        P0,
        "P0 Library Creature",
        ManaCost::generic(1),
    );
    let mut runner = scenario.build();

    let chooser = kill_ao_and_choose_mode(&mut runner, murder, ao, AO_MODE_DIG);
    assert_eq!(
        chooser, P0,
        "the controller of Ao when it died chooses the mode"
    );
    let WaitingFor::DigChoice {
        player,
        selectable_cards,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the stolen Ao's dig mode reaches a DigChoice, got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!(player, P0);
    assert_eq!(selectable_cards, vec![p0_card]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![p0_card],
        })
        .expect("keep P0's card");
    assert!(on_battlefield_under(&runner, p0_card, P0));
    assert_eq!(runner.state().objects[&p1_card].zone, Zone::Library);
    assert!(library(&runner, P1).contains(&p1_card));
    settle(&mut runner);
}

/// R4: the stolen Ao's mode 2 puts two +1/+1 counters on each permanent its
/// controller controls that's a creature or Vehicle (CR 122.1; CR 205.3g:
/// Vehicle is an artifact subtype; CR 301.7). A creature Vehicle gets them
/// once. Control, not ownership, decides (CR 109.5).
#[test]
fn stolen_ao_counter_mode_counts_each_creature_or_vehicle_its_controller_controls() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ao = add_ao(&mut scenario, P1, P0);
    let murder = add_murder(&mut scenario);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let stolen_bear = {
        let mut card = scenario.add_creature(P1, "Stolen Bear", 2, 2);
        card.controlled_by(P0);
        card.id()
    };
    let lent_bear = {
        let mut card = scenario.add_creature(P0, "Lent Bear", 2, 2);
        card.controlled_by(P1);
        card.id()
    };
    let opponent_bear = scenario.add_creature(P1, "Opponent Bear", 2, 2).id();
    let creature_vehicle = {
        let mut card = scenario.add_creature(P0, "Creature Vehicle", 3, 3);
        card.as_artifact_creature().with_subtypes(vec!["Vehicle"]);
        card.id()
    };
    let copter = {
        let mut card = scenario.add_artifact_from_oracle(P0, "Smuggler's Copter", SMUGGLERS_COPTER);
        card.with_subtypes(vec!["Vehicle"]);
        card.id()
    };
    let mind_stone = scenario
        .add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE)
        .id();
    let mut runner = scenario.build();

    let chooser = kill_ao_and_choose_mode(&mut runner, murder, ao, AO_MODE_COUNTERS);
    assert_eq!(chooser, P0);
    settle(&mut runner);

    for (label, id, expected) in [
        ("bear", bear, 2),
        ("stolen bear", stolen_bear, 2),
        ("creature Vehicle", creature_vehicle, 2),
        ("Smuggler's Copter", copter, 2),
        ("Mind Stone", mind_stone, 0),
        ("lent bear", lent_bear, 0),
        ("opponent's bear", opponent_bear, 0),
    ] {
        assert_eq!(plus_one_counters(&runner, id), expected, "{label}");
    }
}

/// Michelangelo's Technique's fixture. P0's library, top to bottom: (a) MV5
/// creature, (b) MV2 creature, (c) MV6 creature, (d) MV7 creature, (e) MV1
/// noncreature artifact, (f) {X}{G} creature, (g) a land, (h) MV3 creature,
/// then three fillers.
struct MichelangeloFixture {
    runner: GameRunner,
    a: ObjectId,
    b: ObjectId,
    c: ObjectId,
    d: ObjectId,
    e: ObjectId,
    f: ObjectId,
    g: ObjectId,
    h: ObjectId,
    fillers: Vec<ObjectId>,
}

impl MichelangeloFixture {
    fn looked_at(&self) -> [ObjectId; 8] {
        [
            self.a, self.b, self.c, self.d, self.e, self.f, self.g, self.h,
        ]
    }

    /// The library mana values of the selectable cards ({X} counts as 0,
    /// CR 202.3e).
    fn mana_values(&self) -> HashMap<ObjectId, u32> {
        HashMap::from([
            (self.a, 5),
            (self.b, 2),
            (self.c, 6),
            (self.d, 7),
            (self.f, 1),
            (self.h, 3),
        ])
    }
}

/// Cast Michelangelo's Technique from hand and stop at its `DigChoice`.
fn michelangelo_at_prompt() -> MichelangeloFixture {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Green, 5));
    let mut fillers: Vec<ObjectId> = (0..3)
        .map(|index| scenario.add_card_to_library_top(P0, &format!("Filler {index}")))
        .collect();
    fillers.reverse();
    let h = library_creature(&mut scenario, P0, "MV3 Creature", ManaCost::generic(3));
    let g = scenario.add_land_to_library_top(P0, "Library Land").id();
    let f = library_creature(
        &mut scenario,
        P0,
        "X Green Creature",
        ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Green],
            generic: 0,
        },
    );
    let e = library_artifact(&mut scenario, "MV1 Artifact", ManaCost::generic(1));
    let d = library_creature(&mut scenario, P0, "MV7 Creature", ManaCost::generic(7));
    let c = library_creature(&mut scenario, P0, "MV6 Creature", ManaCost::generic(6));
    let b = library_creature(&mut scenario, P0, "MV2 Creature", ManaCost::generic(2));
    let a = library_creature(&mut scenario, P0, "MV5 Creature", ManaCost::generic(5));
    let technique = {
        let mut card = scenario.add_spell_to_hand_from_oracle(
            P0,
            "Michelangelo's Technique",
            false,
            MICHELANGELO,
        );
        card.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 4,
        });
        card.id()
    };
    let mut runner = scenario.build();
    runner.cast(technique).resolve();

    let fixture = MichelangeloFixture {
        runner,
        a,
        b,
        c,
        d,
        e,
        f,
        g,
        h,
        fillers,
    };
    let WaitingFor::DigChoice {
        player,
        cards,
        keep_count,
        up_to,
        selectable_cards,
        constraint,
        kept_destination,
        ..
    } = &fixture.runner.state().waiting_for
    else {
        panic!(
            "Michelangelo's Technique reaches a DigChoice, got {}",
            fixture.runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*keep_count, 2);
    assert!(*up_to);
    assert_eq!(id_set(cards), id_set(&fixture.looked_at()));
    assert_eq!(
        id_set(selectable_cards),
        id_set(&[a, b, c, d, f, h]),
        "only the creature cards are selectable"
    );
    assert_eq!(
        *constraint,
        Some(ChooseFromZoneConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 6,
        })
    );
    assert_eq!(*kept_destination, Some(Zone::Battlefield));
    fixture
}

/// R5: an over-budget set is refused with nothing moved; a set at the budget
/// is kept, with the {X}{G} card counting 1 in the library (CR 202.3e).
#[test]
fn michelangelos_technique_keeps_a_set_within_the_budget() {
    let mut fixture = michelangelo_at_prompt();
    let prompt = fixture.runner.state().waiting_for.clone();
    let library_before = library(&fixture.runner, P0);
    assert!(
        fixture
            .runner
            .act(GameAction::SelectCards {
                cards: vec![fixture.a, fixture.b],
            })
            .is_err(),
        "5 + 2 exceeds the budget of 6"
    );
    assert!(
        fixture
            .runner
            .act(GameAction::SelectCards {
                cards: vec![fixture.d],
            })
            .is_err(),
        "a single card of mana value 7 exceeds the budget of 6"
    );
    assert_eq!(fixture.runner.state().waiting_for, prompt);
    assert_eq!(library(&fixture.runner, P0), library_before);

    fixture
        .runner
        .act(GameAction::SelectCards {
            cards: vec![fixture.a, fixture.f],
        })
        .expect("5 + 1 (X is 0 in the library) is within the budget of 6");
    assert!(on_battlefield_under(&fixture.runner, fixture.a, P0));
    assert!(on_battlefield_under(&fixture.runner, fixture.f, P0));
    let library_after = library(&fixture.runner, P0);
    assert_eq!(library_after[..3], fixture.fillers[..]);
    assert_eq!(
        id_set(&library_after[3..]),
        id_set(&[fixture.b, fixture.c, fixture.d, fixture.e, fixture.g, fixture.h]),
        "the rest goes to the bottom, beneath the fillers"
    );
    settle(&mut fixture.runner);
}

/// R6: at the real prompt, the AI's selection domain holds only legal sets
/// (the empty set included), the client is shown the count bound with the
/// budget left to the engine, and keeping nothing is accepted.
#[test]
fn michelangelos_technique_ai_domain_projection_and_empty_keep() {
    let mut fixture = michelangelo_at_prompt();
    let mana_values = fixture.mana_values();
    let selections: Vec<Vec<ObjectId>> = legal_actions(fixture.runner.state())
        .into_iter()
        .filter_map(|action| {
            if let GameAction::SelectCards { cards } = action {
                Some(cards)
            } else {
                None
            }
        })
        .collect();
    assert!(
        selections.iter().any(Vec::is_empty),
        "the AI may keep nothing"
    );
    for selection in &selections {
        assert!(selection.len() <= 2, "at most two cards: {selection:?}");
        let total: u32 = selection.iter().map(|id| mana_values[id]).sum();
        assert!(
            total <= 6,
            "within the budget: {selection:?} totals {total}"
        );
    }
    for refused in [vec![fixture.a, fixture.b], vec![fixture.d]] {
        assert!(
            !selections
                .iter()
                .any(|selection| id_set(selection) == id_set(&refused)),
            "over-budget set offered: {refused:?}"
        );
    }

    assert_eq!(
        select_projection(&fixture.runner),
        SelectionConstraint::EngineValidatedCount { min: 0, max: 2 },
        "an up-to-two keep projects its count; the engine validates the budget"
    );

    fixture
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("keeping no cards is legal");
    let library_after = library(&fixture.runner, P0);
    assert_eq!(library_after[..3], fixture.fillers[..]);
    assert_eq!(
        id_set(&library_after[3..]),
        id_set(&fixture.looked_at()),
        "all eight looked-at cards go to the bottom, beneath the fillers"
    );
    settle(&mut fixture.runner);
}
