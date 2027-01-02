//! Printed beam me up (CR 702.196a): a card is cast from its
//! owner's graveyard for its beam me up cost by also returning a creature its
//! caster controls to its owner's hand, and the spell is exiled however it
//! leaves the stack. A creature that can't be beamed up can't be returned
//! (CR 702.196b).

use crate::support::shared_card_db;
use engine::ai_support::{legal_actions, legal_actions_full, validated_candidate_actions};
use engine::database::card_db::CardDatabase;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, ChosenAttribute, ControllerRef, Effect, FilterProp,
    StaticDefinition, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, ManaChoice, ManaChoicePrompt, PayCostKind, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::{CostPaymentProhibition, ProhibitionScope, StaticMode};
use engine::types::zones::Zone;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed card fixture loads")
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add(
    scenario: &mut GameScenario,
    player: engine::types::player::PlayerId,
    name: &str,
    zone: Zone,
) -> ObjectId {
    scenario.add_real_card(player, name, zone, db())
}

fn add_n(
    scenario: &mut GameScenario,
    player: engine::types::player::PlayerId,
    name: &str,
    count: usize,
) -> Vec<ObjectId> {
    (0..count)
        .map(|_| add(scenario, player, name, Zone::Battlefield))
        .collect()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// How the caster answers each prompt of a beam me up cast.
#[derive(Default)]
struct Answers {
    /// `DecideOptionalCost` index for a casualty offer (0 pays, 1 declines).
    casualty: Option<usize>,
    /// The creature sacrificed when casualty is paid.
    sacrifice: Option<ObjectId>,
    target: Option<TargetRef>,
    returned: Option<ObjectId>,
}

struct CastTrace {
    prompts: Vec<&'static str>,
    /// Every legal target offered at a target prompt.
    target_choices: Vec<TargetRef>,
    return_choices: Vec<ObjectId>,
    variant_options: Vec<(CastingVariant, ManaCost, Option<AbilityCost>)>,
}

fn announce(runner: &mut GameRunner, spell: ObjectId) {
    announce_paying(runner, spell, CastPaymentMode::Auto);
}

fn announce_paying(runner: &mut GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode,
        })
        .expect("the cast is announced");
}

/// Answers every cast prompt until the spell is on the stack, choosing the
/// beam me up route at a casting-variant menu.
fn beam_cast(runner: &mut GameRunner, spell: ObjectId, answers: &Answers) -> CastTrace {
    announce(runner, spell);
    let mut trace = CastTrace {
        prompts: Vec::new(),
        target_choices: Vec::new(),
        return_choices: Vec::new(),
        variant_options: Vec::new(),
    };
    let mut target = answers.target.clone();
    loop {
        let waiting_for = runner.state().waiting_for.clone();
        trace.prompts.push(waiting_for.variant_name());
        let action = match &waiting_for {
            WaitingFor::CastingVariantChoice { options, .. } => {
                trace.variant_options = options
                    .iter()
                    .map(|o| (o.variant, o.mana_cost.clone(), o.additional_cost.clone()))
                    .collect();
                let index = options
                    .iter()
                    .position(|o| o.variant == CastingVariant::BeamMeUp)
                    .expect("the menu offers beam me up");
                GameAction::ChooseCastingVariant { index }
            }
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost {
                index: answers.casualty.expect("a casualty answer"),
            },
            WaitingFor::TargetSelection { target_slots, .. } => {
                trace
                    .target_choices
                    .extend(target_slots.iter().flat_map(|s| s.legal_targets.clone()));
                GameAction::ChooseTarget {
                    target: target.take(),
                }
            }
            WaitingFor::DistributeAmong { total, targets, .. } => GameAction::DistributeAmong {
                distribution: vec![(targets[0].clone(), *total)],
            },
            WaitingFor::PayCost {
                kind: PayCostKind::ReturnToHand,
                choices,
                ..
            } => {
                trace.return_choices = choices.clone();
                GameAction::SelectCards {
                    cards: vec![answers.returned.expect("a creature to return")],
                }
            }
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: vec![answers.sacrifice.expect("a casualty sacrifice")],
            },
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected cast prompt {other:?}"),
        };
        runner.act(action).expect("the cast prompt is answered");
    }
    trace
}

/// Resolves the stack, taking the first card at a library search.
fn resolve_all(runner: &mut GameRunner) {
    for _ in 0..10 {
        runner.advance_until_stack_empty();
        let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for else {
            return;
        };
        let cards = vec![cards[0]];
        runner
            .act(GameAction::SelectCards { cards })
            .expect("the search is answered");
    }
}

/// The legal action that casts `spell`.
fn offered_cast(runner: &GameRunner, spell: ObjectId) -> Option<GameAction> {
    legal_actions(runner.state()).into_iter().find(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

fn offered(runner: &GameRunner, spell: ObjectId) -> bool {
    offered_cast(runner, spell).is_some()
}

fn contains_unimplemented(definition: &AbilityDefinition) -> bool {
    matches!(definition.effect.as_ref(), Effect::Unimplemented { .. })
        || definition
            .sub_ability
            .as_deref()
            .is_some_and(contains_unimplemented)
}

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// Each printed card's Oracle text parses to its beam me up cost with no
/// MTGJSON keyword names, and the loaded face carries the same keyword.
#[test]
fn printed_beam_me_up_lines_parse_to_their_cost() {
    use ManaCostShard::{Black, Blue, Green, Red, White};
    let cards = [
        ("Adversary by Algorithm", cost(3, &[Green])),
        ("Boarding Action", cost(2, &[Red])),
        ("Energize", cost(3, &[Blue])),
        ("Federation Resupply", cost(3, &[White])),
        ("Final Frontier", cost(1, &[Green])),
        ("Open Communications", cost(2, &[Blue])),
        ("Pattern Buffer Preservation", cost(1, &[Black])),
        ("Pure Energy", cost(2, &[White])),
        ("There's Coffee in that Nebula", cost(2, &[White])),
        ("Transporter Malfunction", cost(3, &[Red, Red, Red])),
    ];
    for (name, printed) in cards {
        let face = db().get_face_by_name(name).expect("fixture face");
        let oracle = face.oracle_text.as_deref().expect("oracle text");
        let types: Vec<String> = face
            .card_type
            .core_types
            .iter()
            .map(|t| t.to_string())
            .collect();
        let subtypes = face.card_type.subtypes.clone();
        let parsed = parse_oracle_text(oracle, name, &[], &types, &subtypes);
        let expected = Keyword::BeamMeUp(printed);
        assert_eq!(parsed.extracted_keywords, vec![expected.clone()], "{name}");
        assert!(
            !parsed.abilities.iter().any(contains_unimplemented),
            "{name}: {parsed:#?}"
        );
        assert!(
            face.keywords.contains(&expected),
            "{name}: {:?}",
            face.keywords
        );
    }
}

/// Final Frontier with one Forest and Llanowar Elves: the Elves' mana pays
/// {1}{G} before it returns (CR 601.2g + CR 601.2h).
#[test]
fn final_frontier_spends_the_returned_elves_mana() {
    let mut scenario = main_phase();
    add(&mut scenario, P0, "Forest", Zone::Battlefield);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    let fetched = add(&mut scenario, P0, "Forest", Zone::Library);
    let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
    let mut runner = scenario.build();

    let trace = beam_cast(
        &mut runner,
        frontier,
        &Answers {
            returned: Some(elves),
            ..Answers::default()
        },
    );

    assert_eq!(trace.return_choices, vec![elves]);
    assert_eq!(trace.prompts, vec!["PayCost", "Priority"]);
    assert_eq!(zone(&runner, frontier), Zone::Stack);
    assert_eq!(zone(&runner, elves), Zone::Hand);
    resolve_all(&mut runner);
    assert_eq!(zone(&runner, fetched), Zone::Battlefield);
    assert!(runner.state().objects[&fetched].tapped);
    assert_eq!(zone(&runner, frontier), Zone::Exile);
}

struct EnergizeBoard {
    runner: GameRunner,
    energize: ObjectId,
    elves: ObjectId,
    giant: ObjectId,
    opponent_bears: ObjectId,
}

fn energize_board(islands: usize, own: &[&str]) -> (EnergizeBoard, Vec<ObjectId>) {
    let mut scenario = main_phase();
    add_n(&mut scenario, P0, "Island", islands);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    let own = own
        .iter()
        .map(|name| add(&mut scenario, P0, name, Zone::Battlefield))
        .collect();
    let giant = add(&mut scenario, P1, "Hill Giant", Zone::Battlefield);
    let opponent_bears = add(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let energize = add(&mut scenario, P0, "Energize", Zone::Graveyard);
    (
        EnergizeBoard {
            runner: scenario.build(),
            energize,
            elves,
            giant,
            opponent_bears,
        },
        own,
    )
}

/// With Silverquill's casualty declined, Energize's target is chosen before
/// the return (CR 601.2c before CR 601.2h), and the Elves' mana still pays.
#[test]
fn energize_chooses_its_target_before_the_return_with_casualty_declined() {
    let (mut board, _) = energize_board(3, &["Silverquill, the Disputant"]);

    let trace = beam_cast(
        &mut board.runner,
        board.energize,
        &Answers {
            casualty: Some(1),
            target: Some(TargetRef::Object(board.giant)),
            returned: Some(board.elves),
            ..Answers::default()
        },
    );

    assert_eq!(
        trace.prompts,
        vec![
            "OptionalCostChoice",
            "TargetSelection",
            "PayCost",
            "Priority"
        ]
    );
    resolve_all(&mut board.runner);
    assert_eq!(zone(&board.runner, board.giant), Zone::Hand);
    assert!(board.runner.state().players[1].hand.contains(&board.giant));
    assert_eq!(zone(&board.runner, board.energize), Zone::Exile);
}

/// Anhelo offers casualty 2 (Grizzly Bears has power 2); declined, the
/// targetless Final Frontier still spends the returned Elves' mana.
#[test]
fn final_frontier_with_anhelo_casualty_declined() {
    let mut scenario = main_phase();
    add(&mut scenario, P0, "Forest", Zone::Battlefield);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    add(&mut scenario, P0, "Anhelo, the Painter", Zone::Battlefield);
    add(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    add(&mut scenario, P0, "Forest", Zone::Library);
    let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
    let mut runner = scenario.build();

    let trace = beam_cast(
        &mut runner,
        frontier,
        &Answers {
            casualty: Some(1),
            returned: Some(elves),
            ..Answers::default()
        },
    );

    assert_eq!(
        trace.prompts,
        vec!["OptionalCostChoice", "PayCost", "Priority"]
    );
    assert_eq!(zone(&runner, frontier), Zone::Stack);
    assert_eq!(zone(&runner, elves), Zone::Hand);
}

/// Casualty paid with Grizzly Bears (CR 702.153a): the copy resolves and the
/// beamed original is exiled.
#[test]
fn energize_with_casualty_paid_exiles_the_original() {
    let (mut board, own) = energize_board(5, &["Silverquill, the Disputant", "Grizzly Bears"]);
    let own_bears = own[1];

    beam_cast(
        &mut board.runner,
        board.energize,
        &Answers {
            casualty: Some(0),
            sacrifice: Some(own_bears),
            target: Some(TargetRef::Object(board.giant)),
            returned: Some(board.elves),
        },
    );
    for _ in 0..10 {
        board.runner.advance_until_stack_empty();
        if !matches!(
            board.runner.state().waiting_for,
            WaitingFor::CopyRetarget { .. }
        ) {
            break;
        }
        board
            .runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(board.opponent_bears)),
            })
            .expect("the copy is retargeted");
    }

    assert!(board.runner.state().stack.is_empty());
    assert_eq!(zone(&board.runner, board.opponent_bears), Zone::Hand);
    assert_eq!(zone(&board.runner, board.giant), Zone::Hand);
    assert_eq!(zone(&board.runner, board.energize), Zone::Exile);
    assert_eq!(zone(&board.runner, own_bears), Zone::Graveyard);
    assert_eq!(zone(&board.runner, board.elves), Zone::Hand);
}

/// Passes priority until the stack is empty and returns how `spell` left it.
fn resolution_outcomes(runner: &mut GameRunner, spell: ObjectId) -> Vec<StackResolutionOutcome> {
    let mut outcomes = Vec::new();
    while !runner.state().stack.is_empty() {
        let passed = runner.act(GameAction::PassPriority).expect("a pass");
        outcomes.extend(passed.events.iter().filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id == spell => {
                Some(*outcome)
            }
            _ => None,
        }));
    }
    outcomes
}

/// Transporter Malfunction may target the Elves it then returns: the target is
/// legal when chosen and illegal on resolution (CR 400.7 + CR 608.2b), so the
/// spell doesn't resolve. Aimed at the opponent it does. Both ways it's exiled.
#[test]
fn transporter_malfunction_fizzles_into_exile() {
    for (at_elves, outcome, life) in [
        (true, StackResolutionOutcome::AllTargetsIllegal, 20),
        (false, StackResolutionOutcome::Resolved, 17),
    ] {
        let mut scenario = main_phase();
        add_n(&mut scenario, P0, "Mountain", 5);
        let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
        let card = "Transporter Malfunction";
        let malfunction = add(&mut scenario, P0, card, Zone::Graveyard);
        let mut runner = scenario.build();
        let target = if at_elves {
            TargetRef::Object(elves)
        } else {
            TargetRef::Player(P1)
        };

        let trace = beam_cast(
            &mut runner,
            malfunction,
            &Answers {
                target: Some(target),
                returned: Some(elves),
                ..Answers::default()
            },
        );

        assert_eq!(
            trace.prompts,
            vec!["TargetSelection", "PayCost", "Priority"]
        );
        assert_eq!(zone(&runner, elves), Zone::Hand);
        assert_eq!(resolution_outcomes(&mut runner, malfunction), vec![outcome]);
        assert_eq!(runner.state().players[1].life, life);
        assert_eq!(zone(&runner, malfunction), Zone::Exile);
    }
}

/// Pure Energy divides its counters (CR 601.2d) before costs are paid, and
/// the Elves' mana still pays {2}{W} before they return.
#[test]
fn pure_energy_divides_before_the_return() {
    let board = |plains: usize| {
        let mut scenario = main_phase();
        add_n(&mut scenario, P0, "Plains", plains);
        let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
        let bears = add(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
        let energy = add(&mut scenario, P0, "Pure Energy", Zone::Graveyard);
        (scenario.build(), elves, bears, energy)
    };

    let (runner, _, _, energy) = board(1);
    assert!(!offered(&runner, energy), "one mana short");

    let (mut runner, elves, bears, energy) = board(2);
    assert!(offered(&runner, energy));
    let trace = beam_cast(
        &mut runner,
        energy,
        &Answers {
            target: Some(TargetRef::Object(bears)),
            returned: Some(elves),
            ..Answers::default()
        },
    );

    assert_eq!(
        trace.prompts,
        vec![
            "TargetSelection",
            "TargetSelection",
            "DistributeAmong",
            "PayCost",
            "Priority"
        ]
    );
    assert_eq!(trace.return_choices, vec![elves]);
    assert_eq!(zone(&runner, energy), Zone::Stack);
    assert_eq!(zone(&runner, elves), Zone::Hand);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    resolve_all(&mut runner);
    assert_eq!(
        runner.state().objects[&bears].power(engine::game::object_reads::Reader::Outside),
        Some(4)
    );
    assert_eq!(zone(&runner, energy), Zone::Exile);
}

/// Beams Energize at the opponent's Hill Giant, passes, and lets the
/// opponent cast `response` targeting it.
fn energize_answered_by(response: &str, islands: usize) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    add_n(&mut scenario, P0, "Island", 3);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    let giant = add(&mut scenario, P1, "Hill Giant", Zone::Battlefield);
    add_n(&mut scenario, P1, "Island", islands);
    add(&mut scenario, P1, "Island", Zone::Library);
    let response = add(&mut scenario, P1, response, Zone::Hand);
    let energize = add(&mut scenario, P0, "Energize", Zone::Graveyard);
    let mut runner = scenario.build();
    beam_cast(
        &mut runner,
        energize,
        &Answers {
            target: Some(TargetRef::Object(giant)),
            returned: Some(elves),
            ..Answers::default()
        },
    );
    runner
        .act(GameAction::PassPriority)
        .expect("the caster passes");
    runner.cast(response).target_object(energize).commit();
    resolve_all(&mut runner);
    (runner, energize, giant)
}

/// Cancel counters a beamed Energize, which is exiled instead of put into its
/// owner's graveyard (CR 701.6a).
#[test]
fn countered_beam_spell_is_exiled() {
    let (runner, energize, giant) = energize_answered_by("Cancel", 3);
    assert_eq!(zone(&runner, giant), Zone::Battlefield);
    assert_eq!(zone(&runner, energize), Zone::Exile);
}

/// Remand's "put it into its owner's hand instead" still exiles a beamed spell.
#[test]
fn remanded_beam_spell_is_exiled() {
    let (runner, energize, giant) = energize_answered_by("Remand", 2);
    assert_eq!(zone(&runner, giant), Zone::Battlefield);
    assert_eq!(zone(&runner, energize), Zone::Exile);
}

/// Unsubstantiate returns a beamed spell to hand: it is exiled instead.
#[test]
fn bounced_beam_spell_is_exiled() {
    let (runner, energize, giant) = energize_answered_by("Unsubstantiate", 2);
    assert_eq!(zone(&runner, giant), Zone::Battlefield);
    assert_eq!(zone(&runner, energize), Zone::Exile);
}

/// Open Communications cast normally from hand resolves to the graveyard.
#[test]
fn hand_cast_beam_card_goes_to_the_graveyard() {
    let mut scenario = main_phase();
    add(&mut scenario, P0, "Island", Zone::Battlefield);
    add(&mut scenario, P0, "Island", Zone::Library);
    let communications = add(&mut scenario, P0, "Open Communications", Zone::Hand);
    let mut runner = scenario.build();

    let outcome = runner.cast(communications).resolve();

    assert_eq!(outcome.zone_of(communications), Zone::Graveyard);
    assert_eq!(outcome.hand_drawn(P0), 1);
}

/// The graveyard route is offered only when the beam me up cost and a
/// creature to return are both available, and only from its owner's graveyard.
#[test]
fn beam_me_up_is_offered_only_when_payable() {
    let board = |islands: usize, elves: bool, owner| {
        let mut scenario = main_phase();
        add_n(&mut scenario, P0, "Island", islands);
        if elves {
            add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
        }
        let communications = add(&mut scenario, owner, "Open Communications", Zone::Graveyard);
        let runner = scenario.build();
        offered(&runner, communications)
    };

    assert!(!board(3, false, P0), "no creature to return");
    assert!(board(2, true, P0), "the Elves pay and return");
    assert!(!board(1, true, P0), "one mana short");
    assert!(!board(3, true, P1), "the opponent's graveyard");
}

/// Sorcery timing (CR 117.1a): not offered with a nonempty stack, in combat,
/// or on the opponent's turn, where the instant Opt is.
#[test]
fn beam_sorcery_keeps_sorcery_timing() {
    let board = || {
        let mut scenario = main_phase();
        add(&mut scenario, P0, "Forest", Zone::Battlefield);
        add(&mut scenario, P0, "Island", Zone::Battlefield);
        add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
        add(&mut scenario, P0, "Island", Zone::Library);
        let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
        let opt = add(&mut scenario, P0, "Opt", Zone::Hand);
        add(&mut scenario, P1, "Island", Zone::Library);
        (scenario, frontier, opt)
    };

    let (scenario, frontier, _) = board();
    assert!(
        offered(&scenario.build(), frontier),
        "main phase, empty stack"
    );

    let (scenario, frontier, opt) = board();
    let mut runner = scenario.build();
    runner.cast(opt).commit();
    assert!(!runner.state().stack.is_empty());
    assert!(!offered(&runner, frontier), "nonempty stack");

    let (mut scenario, frontier, opt) = board();
    scenario.at_phase(Phase::BeginCombat);
    let runner = scenario.build();
    assert!(offered(&runner, opt), "an instant in combat");
    assert!(!offered(&runner, frontier), "combat");

    let (mut scenario, frontier, opt) = board();
    scenario.at_phase(Phase::End);
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::Upkeep);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner
        .act(GameAction::PassPriority)
        .expect("the opponent passes in their main phase");
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(offered(&runner, opt), "an instant on the opponent's turn");
    assert!(!offered(&runner, frontier), "opponent's turn");
}

/// A creature the caster controls but does not own can be returned; it goes
/// to its owner's hand.
#[test]
fn stolen_creature_returns_to_its_owners_hand() {
    let mut scenario = main_phase();
    add_n(&mut scenario, P0, "Island", 9);
    let bears = add(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let giant = add(&mut scenario, P1, "Hill Giant", Zone::Battlefield);
    let mind_control = add(&mut scenario, P0, "Mind Control", Zone::Hand);
    let energize = add(&mut scenario, P0, "Energize", Zone::Graveyard);
    let mut runner = scenario.build();
    runner.cast(mind_control).target_object(bears).resolve();
    assert_eq!(runner.state().objects[&bears].controller, P0);

    let trace = beam_cast(
        &mut runner,
        energize,
        &Answers {
            target: Some(TargetRef::Object(giant)),
            returned: Some(bears),
            ..Answers::default()
        },
    );

    assert_eq!(trace.return_choices, vec![bears]);
    assert!(runner.state().players[1].hand.contains(&bears));
}

/// Ark of Hunger's play permission and beam me up are offered side by side;
/// the beam me up choice pays its own cost and exiles the spell.
#[test]
fn beam_me_up_beside_a_play_permission() {
    let mut scenario = main_phase();
    add_n(&mut scenario, P0, "Island", 3);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    let ark = add(&mut scenario, P0, "Ark of Hunger", Zone::Battlefield);
    let communications = add(&mut scenario, P0, "Open Communications", Zone::Library);
    let mut runner = scenario.build();
    runner.activate(ark, 0).resolve();
    assert_eq!(zone(&runner, communications), Zone::Graveyard);

    let trace = beam_cast(
        &mut runner,
        communications,
        &Answers {
            returned: Some(elves),
            ..Answers::default()
        },
    );

    let variants: Vec<_> = trace.variant_options.iter().map(|o| o.0).collect();
    assert!(variants.contains(&CastingVariant::Normal), "{variants:?}");
    let returned_creature = AbilityCost::ReturnToHand {
        count: 1,
        filter: Some(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::CanBeBeamedUp]),
        )),
        from_zone: None,
    };
    // `CastingVariantModal.test.tsx` renders this same JSON.
    assert_eq!(
        serde_json::to_value(&returned_creature).unwrap(),
        serde_json::json!({
            "type": "ReturnToHand",
            "count": 1,
            "filter": {
                "type": "Typed",
                "type_filters": ["Creature"],
                "controller": "You",
                "properties": [{ "type": "CanBeBeamedUp" }],
            },
        })
    );
    assert!(trace.variant_options.contains(&(
        CastingVariant::BeamMeUp,
        cost(2, &[ManaCostShard::Blue]),
        Some(returned_creature)
    )));
    assert_eq!(zone(&runner, elves), Zone::Hand);
    resolve_all(&mut runner);
    assert_eq!(zone(&runner, communications), Zone::Exile);
}

/// Thalia's tax applies to the beam me up cost (CR 601.2f), while the
/// spell's mana value stays its printed {U} (CR 118.9c + CR 202.3).
#[test]
fn cost_increase_applies_and_mana_value_is_unchanged() {
    let board = |islands: usize| {
        let mut scenario = main_phase();
        let islands = add_n(&mut scenario, P0, "Island", islands);
        let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
        add(
            &mut scenario,
            P1,
            "Thalia, Guardian of Thraben",
            Zone::Battlefield,
        );
        add(&mut scenario, P0, "Island", Zone::Library);
        let communications = add(&mut scenario, P0, "Open Communications", Zone::Graveyard);
        (scenario.build(), islands, elves, communications)
    };

    let (runner, _, _, communications) = board(2);
    assert!(
        !offered(&runner, communications),
        "{{2}}{{U}} alone is short"
    );

    let (mut runner, islands, elves, communications) = board(3);
    beam_cast(
        &mut runner,
        communications,
        &Answers {
            returned: Some(elves),
            ..Answers::default()
        },
    );
    assert!(islands.iter().all(|id| runner.state().objects[id].tapped));
    assert_eq!(zone(&runner, elves), Zone::Hand);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert_eq!(zone(&runner, communications), Zone::Stack);
    assert_eq!(
        runner.state().objects[&communications]
            .mana_cost
            .mana_value(),
        1
    );
}

/// Cancelling at the return prompt leaves the board as it was.
#[test]
fn cancel_at_the_return_prompt_restores_the_board() {
    let mut scenario = main_phase();
    let forest = add(&mut scenario, P0, "Forest", Zone::Battlefield);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
    let mut runner = scenario.build();
    announce(&mut runner, frontier);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::ReturnToHand,
            ..
        }
    ));

    runner
        .act(GameAction::CancelCast)
        .expect("the cast is cancelled");

    assert_eq!(zone(&runner, elves), Zone::Battlefield);
    assert_eq!(zone(&runner, frontier), Zone::Graveyard);
    assert!(!runner.state().objects[&forest].tapped);
    assert!(!runner.state().objects[&elves].tapped);
    assert!(runner.state().pending_cast.is_none());
}

/// Marooned's printed prohibition: `CantUntap` and the beam me up bar on the
/// enchanted permanent.
#[test]
fn marooned_parses_to_both_restrictions() {
    let face = db().get_face_by_name("Marooned").expect("fixture face");
    let oracle = face.oracle_text.as_deref().expect("oracle text");
    let parsed = parse_oracle_text(
        oracle,
        "Marooned",
        &[],
        &["Enchantment".to_string()],
        &["Aura".to_string()],
    );
    let enchanted =
        TargetFilter::Typed(TypedFilter::permanent().properties(vec![FilterProp::EnchantedBy]));
    let expected = vec![
        (StaticMode::CantUntap, Some(enchanted.clone())),
        (
            StaticMode::CantPayCost {
                who: ProhibitionScope::AllPlayers,
                cost: CostPaymentProhibition::BeamUp {
                    filter: enchanted.clone(),
                },
            },
            Some(enchanted),
        ),
    ];
    let modes = |statics: &[StaticDefinition]| -> Vec<_> {
        statics
            .iter()
            .map(|s| (s.mode.clone(), s.affected.clone()))
            .collect()
    };

    assert_eq!(modes(&parsed.statics), expected);
    assert_eq!(parsed.triggers.len(), 1);
    assert!(!format!("{parsed:?}").contains("Unimplemented"));
    assert_eq!(modes(&face.static_abilities), expected);
    assert_eq!(face.metadata.confirmed_misparse, None);
}

/// Puts `controller`'s Marooned on `host_name`, the only legal host so far.
fn maroon(
    scenario: &mut GameScenario,
    (host_controller, host_name): (engine::types::player::PlayerId, &str),
    controller: engine::types::player::PlayerId,
) -> (ObjectId, ObjectId) {
    let host = add(scenario, host_controller, host_name, Zone::Battlefield);
    let marooned = add(scenario, controller, "Marooned", Zone::Battlefield);
    (host, marooned)
}

fn assert_attached(runner: &GameRunner, (host, marooned): (ObjectId, ObjectId)) {
    assert_eq!(
        runner.state().objects[&marooned].attached_to,
        Some(AttachTarget::Object(host))
    );
}

fn return_prompt(runner: &GameRunner) -> Option<Vec<ObjectId>> {
    match &runner.state().waiting_for {
        WaitingFor::PayCost {
            kind: PayCostKind::ReturnToHand,
            choices,
            ..
        } => Some(choices.clone()),
        _ => None,
    }
}

fn tap_land(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, by_object) = legal_actions_full(runner.state());
    let tap = by_object[&land]
        .iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("the land can be tapped for mana")
        .clone();
    runner.act(tap).expect("the land is tapped");
}

fn tap_if_untapped(runner: &mut GameRunner, land: ObjectId) {
    if !runner.state().objects[&land].tapped {
        tap_land(runner, land);
    }
}

/// Activates the mana ability of `source` during a payment or before it.
fn activate_for_mana(runner: &mut GameRunner, source: ObjectId) {
    let activation = match &runner.state().waiting_for {
        WaitingFor::ManaSourceSelection { options, .. } => GameAction::ActivateManaSource {
            selection: (options.iter())
                .find(|option| option.source.object_id == source)
                .expect("the source is offered")
                .clone(),
        },
        _ => GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    };
    runner
        .act(activation)
        .expect("the mana ability is activated");
}

/// Sacrifices `creature` to the mana ability of `source`, which may be itself.
fn sacrifice_to(runner: &mut GameRunner, source: ObjectId, creature: ObjectId) {
    activate_for_mana(runner, source);
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![creature],
            })
            .expect("the creature is sacrificed");
    }
    // CR 111.7: a sacrificed token is gone.
    let sacrificed = runner.state().objects.get(&creature);
    assert!(sacrificed.is_none_or(|object| object.zone == Zone::Graveyard));
}

/// Confirms the mana payment and returns the events it caused.
fn confirm_payment(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::PassPriority)
        .expect("the mana payment is confirmed")
        .events
}

/// The cast was reversed: the card is back in its graveyard, nothing is on the
/// stack, and no spell was cast (CR 734.1).
fn assert_cast_reversed(runner: &GameRunner, spell: ObjectId, events: &[GameEvent]) {
    assert_eq!(return_prompt(runner), None);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast { .. })));
    assert!(runner.state().pending_cast.is_none());
    assert!(runner.state().stack.is_empty());
    assert_eq!(zone(runner, spell), Zone::Graveyard);
}

/// The opponent's Marooned bars Final Frontier's caster from returning the
/// enchanted Grizzly Bears; the Elves are the only choice.
#[test]
fn marooned_creature_is_not_a_return_choice() {
    let mut scenario = main_phase();
    let marooned = maroon(&mut scenario, (P0, "Grizzly Bears"), P1);
    add(&mut scenario, P0, "Forest", Zone::Battlefield);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    add(&mut scenario, P0, "Forest", Zone::Library);
    let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
    let mut runner = scenario.build();
    assert_attached(&runner, marooned);

    let trace = beam_cast(
        &mut runner,
        frontier,
        &Answers {
            returned: Some(elves),
            ..Answers::default()
        },
    );

    assert_eq!(trace.return_choices, vec![elves]);
    assert_eq!(trace.prompts, vec!["PayCost", "Priority"]);
    assert_eq!(zone(&runner, elves), Zone::Hand);
    assert_eq!(zone(&runner, frontier), Zone::Stack);
}

/// With Marooned on the caster's only creature the cast isn't offered, and an
/// announced one is reversed because its return can't be paid (CR 601.2h).
#[test]
fn marooned_only_creature_cannot_pay_the_return() {
    let mut scenario = main_phase();
    let marooned = maroon(&mut scenario, (P0, "Grizzly Bears"), P1);
    let forests = add_n(&mut scenario, P0, "Forest", 2);
    let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
    let mut runner = scenario.build();
    assert_attached(&runner, marooned);

    assert!(!offered(&runner, frontier));
    announce(&mut runner, frontier);
    assert_eq!(runner.state().waiting_for.variant_name(), "ManaPayment");
    for forest in forests {
        tap_land(&mut runner, forest);
    }
    let events = confirm_payment(&mut runner);

    assert_cast_reversed(&runner, frontier, &events);
    assert_eq!(zone(&runner, marooned.0), Zone::Battlefield);
}

/// Marooned on the opponent's Hill Giant leaves the caster's Bears returnable.
#[test]
fn marooned_elsewhere_leaves_the_return_payable() {
    let mut scenario = main_phase();
    let marooned = maroon(&mut scenario, (P1, "Hill Giant"), P1);
    add_n(&mut scenario, P0, "Forest", 2);
    let bears = add(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
    let mut runner = scenario.build();
    assert_attached(&runner, marooned);

    assert!(offered(&runner, frontier));
    let trace = beam_cast(
        &mut runner,
        frontier,
        &Answers {
            returned: Some(bears),
            ..Answers::default()
        },
    );

    assert_eq!(trace.return_choices, vec![bears]);
    assert_eq!(zone(&runner, bears), Zone::Hand);
    assert_eq!(zone(&runner, frontier), Zone::Stack);
}

/// The Elves leave during the mana window, so the return is chosen from what is
/// left: nothing when Marooned is on the Bears, the Bears when it isn't.
#[test]
fn return_choices_are_read_after_the_mana_window() {
    for on_bears in [true, false] {
        let mut scenario = main_phase();
        let host = if on_bears {
            (P0, "Grizzly Bears")
        } else {
            (P1, "Hill Giant")
        };
        let marooned = maroon(&mut scenario, host, P1);
        let bears = if on_bears {
            marooned.0
        } else {
            add(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield)
        };
        let mut board = altar_board(scenario, &[]);
        assert_attached(&board.runner, marooned);

        board.open_window();
        board.sacrifice(board.elves);
        let events = board.tap_and_confirm();

        if on_bears {
            assert_cast_reversed(&board.runner, board.frontier, &events);
        } else {
            assert_eq!(return_prompt(&board.runner), Some(vec![bears]));
        }
        assert_eq!(zone(&board.runner, bears), Zone::Battlefield);
    }
}

/// Marooned doesn't stop Energize from targeting its host, only the return.
#[test]
fn marooned_creature_is_still_a_legal_target() {
    let mut scenario = main_phase();
    add_n(&mut scenario, P0, "Island", 3);
    let marooned = maroon(&mut scenario, (P1, "Hill Giant"), P0);
    let giant = marooned.0;
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    add(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let energize = add(&mut scenario, P0, "Energize", Zone::Graveyard);
    let mut runner = scenario.build();
    assert_attached(&runner, marooned);

    let trace = beam_cast(
        &mut runner,
        energize,
        &Answers {
            target: Some(TargetRef::Object(giant)),
            returned: Some(elves),
            ..Answers::default()
        },
    );

    assert!(trace.target_choices.contains(&TargetRef::Object(giant)));
    assert_eq!(trace.return_choices, vec![elves]);
    resolve_all(&mut runner);
    assert_eq!(zone(&runner, giant), Zone::Hand);
    assert!(runner.state().players[1].hand.contains(&giant));
    assert_eq!(zone(&runner, energize), Zone::Exile);
}

/// Arctic Merfolk's kicker return is not a beam me up cost, so Marooned's
/// Grizzly Bears can pay it.
#[test]
fn marooned_creature_can_pay_another_return_cost() {
    let mut scenario = main_phase();
    add_n(&mut scenario, P0, "Island", 2);
    let marooned = maroon(&mut scenario, (P0, "Grizzly Bears"), P1);
    let bears = marooned.0;
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    let merfolk = add(&mut scenario, P0, "Arctic Merfolk", Zone::Hand);
    let mut runner = scenario.build();
    assert_attached(&runner, marooned);

    announce(&mut runner, merfolk);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the kicker is paid");
    assert_eq!(return_prompt(&runner), Some(vec![bears, elves]));
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("the Bears are returned");
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, bears), Zone::Hand);
    assert_eq!(zone(&runner, merfolk), Zone::Battlefield);
}

/// Final Frontier in the graveyard with a Forest, Ashnod's Altar and Llanowar
/// Elves to pay for it by hand.
struct AltarBoard {
    runner: GameRunner,
    frontier: ObjectId,
    forest: ObjectId,
    altar: ObjectId,
    elves: ObjectId,
    others: Vec<ObjectId>,
}

fn altar_board(mut scenario: GameScenario, others: &[&str]) -> AltarBoard {
    let forest = add(&mut scenario, P0, "Forest", Zone::Battlefield);
    let altar = add(&mut scenario, P0, "Ashnod's Altar", Zone::Battlefield);
    let elves = add(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    let others = others
        .iter()
        .map(|name| add(&mut scenario, P0, name, Zone::Battlefield))
        .collect();
    add(&mut scenario, P0, "Forest", Zone::Library);
    let frontier = add(&mut scenario, P0, "Final Frontier", Zone::Graveyard);
    AltarBoard {
        runner: scenario.build(),
        frontier,
        forest,
        altar,
        elves,
        others,
    }
}

impl AltarBoard {
    /// Announces Final Frontier; the mana window opens before any return.
    fn open_window(&mut self) {
        announce_paying(&mut self.runner, self.frontier, CastPaymentMode::Manual);
        assert_eq!(
            self.runner.state().waiting_for.variant_name(),
            "ManaPayment"
        );
    }

    fn sacrifice(&mut self, creature: ObjectId) {
        sacrifice_to(&mut self.runner, self.altar, creature);
    }

    fn tap_and_confirm(&mut self) -> Vec<GameEvent> {
        tap_land(&mut self.runner, self.forest);
        confirm_payment(&mut self.runner)
    }

    fn pool(&self, color: ManaType) -> usize {
        self.runner.state().players[0].mana_pool.count_color(color)
    }
}

/// A creature sacrificed for mana (CR 601.2g) can't also be returned when the
/// cost is paid (CR 601.2h); the surviving one can.
#[test]
fn creature_sacrificed_for_mana_cannot_be_returned() {
    for lose_elves in [false, true] {
        let mut board = altar_board(main_phase(), &["Grizzly Bears"]);
        let bears = board.others[0];
        let (lost, kept) = if lose_elves {
            (board.elves, bears)
        } else {
            (bears, board.elves)
        };

        board.open_window();
        board.sacrifice(lost);
        board.tap_and_confirm();

        assert_eq!(return_prompt(&board.runner), Some(vec![kept]));
        assert!(board
            .runner
            .act(GameAction::SelectCards { cards: vec![lost] })
            .is_err());
        board
            .runner
            .act(GameAction::SelectCards { cards: vec![kept] })
            .expect("the surviving creature is returned");
        assert_eq!(zone(&board.runner, board.frontier), Zone::Stack);
        assert_eq!(zone(&board.runner, kept), Zone::Hand);
        assert_eq!(zone(&board.runner, lost), Zone::Graveyard);
    }
}

/// Sacrificing the only creature for mana leaves nothing to return, so the cast
/// is reversed; each mana ability is wholly kept or wholly undone (CR 734.1).
#[test]
fn sacrificing_the_only_creature_reverses_the_cast() {
    let mut board = altar_board(main_phase(), &[]);

    board.open_window();
    board.sacrifice(board.elves);
    let events = board.tap_and_confirm();

    assert_cast_reversed(&board.runner, board.frontier, &events);
    let forest_tapped = board.runner.state().objects[&board.forest].tapped;
    let elves_sacrificed = zone(&board.runner, board.elves) == Zone::Graveyard;
    assert_eq!(board.pool(ManaType::Green), usize::from(forest_tapped));
    assert_eq!(
        board.pool(ManaType::Colorless),
        2 * usize::from(elves_sacrificed)
    );
}

/// Undoing in the mana window reverses the cast, which can then be made again
/// (CR 734.1 + CR 734.2).
#[test]
fn cancel_in_the_mana_window_reverses_the_cast() {
    for tap_first in [false, true] {
        let mut board = altar_board(main_phase(), &["Grizzly Bears"]);
        assert!(offered(&board.runner, board.frontier));

        board.open_window();
        if tap_first {
            tap_land(&mut board.runner, board.forest);
        }
        let events = board
            .runner
            .act(GameAction::CancelCast)
            .expect("the cast is cancelled")
            .events;

        assert_cast_reversed(&board.runner, board.frontier, &events);
        assert_eq!(zone(&board.runner, board.elves), Zone::Battlefield);
        assert_eq!(zone(&board.runner, board.others[0]), Zone::Battlefield);
        assert!(offered(&board.runner, board.frontier));
        let forest_tapped = board.runner.state().objects[&board.forest].tapped;
        assert!(tap_first || !forest_tapped);
        assert_eq!(board.pool(ManaType::Green), usize::from(forest_tapped));
        assert_eq!(
            board.runner.state().players[0].mana_pool.total(),
            usize::from(forest_tapped)
        );
    }
}

/// Open Communications in the graveyard with `islands` Islands and `creature`.
fn communications_board(
    mut scenario: GameScenario,
    islands: usize,
    creature: &str,
) -> (GameRunner, ObjectId, ObjectId) {
    add_n(&mut scenario, P0, "Island", islands);
    let creature = add(&mut scenario, P0, creature, Zone::Battlefield);
    add(&mut scenario, P0, "Island", Zone::Library);
    let communications = add(&mut scenario, P0, "Open Communications", Zone::Graveyard);
    (scenario.build(), communications, creature)
}

/// Baral, a legendary blue commander, may go to the command zone instead when he
/// is returned (CR 903.9b); the cast waits for that choice and completes either
/// way. Four Islands pay his {1}{U} and then {1}{U}, the {2}{U} he reduces.
#[test]
fn returned_commander_may_go_to_the_command_zone() {
    for (index, destination) in [(0, Zone::Command), (1, Zone::Hand)] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        add_n(&mut scenario, P0, "Island", 4);
        let baral = "Baral, Chief of Compliance";
        let baral = add(&mut scenario, P0, baral, Zone::Command);
        scenario.with_commander(baral);
        add(&mut scenario, P0, "Island", Zone::Library);
        let communications = add(&mut scenario, P0, "Open Communications", Zone::Graveyard);
        let mut runner = scenario.build();
        runner.cast(baral).resolve();
        assert_eq!(zone(&runner, baral), Zone::Battlefield);

        cast_as_offered(&mut runner, communications);
        assert_eq!(return_prompt(&runner), Some(vec![baral]));
        runner
            .act(GameAction::SelectCards { cards: vec![baral] })
            .expect("the commander is returned");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ));
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("the owner chooses the zone");

        assert_eq!(zone(&runner, baral), destination);
        assert_eq!(zone(&runner, communications), Zone::Stack);
        resolve_all(&mut runner);
        assert_eq!(zone(&runner, communications), Zone::Exile);
    }
}

/// A returned token pays the cost and ceases to exist (CR 111.7).
#[test]
fn returned_token_pays_the_cost() {
    let mut scenario = main_phase();
    add_n(&mut scenario, P0, "Mountain", 5);
    let action = add(&mut scenario, P0, "Boarding Action", Zone::Hand);
    let mut runner = scenario.build();
    runner.cast(action).resolve();
    let tokens = |runner: &GameRunner| -> Vec<ObjectId> {
        let state = runner.state();
        (state.battlefield.iter().copied())
            .filter(|id| state.objects[id].is_token)
            .collect()
    };
    let warrior = tokens(&runner)[0];

    let trace = beam_cast(
        &mut runner,
        action,
        &Answers {
            returned: Some(warrior),
            ..Answers::default()
        },
    );

    assert_eq!(trace.return_choices, vec![warrior]);
    assert!(runner.state().players[0].hand.is_empty());
    assert!(tokens(&runner).is_empty());
    resolve_all(&mut runner);
    assert_eq!(tokens(&runner).len(), 1);
    assert_eq!(zone(&runner, action), Zone::Exile);
}

/// Thragtusk's leaves-the-battlefield trigger goes on the stack above the
/// spell it was returned for (CR 603.3).
#[test]
fn leaves_trigger_of_the_returned_creature_resolves_first() {
    let (mut runner, communications, thragtusk) =
        communications_board(main_phase(), 3, "Thragtusk");

    beam_cast(
        &mut runner,
        communications,
        &Answers {
            returned: Some(thragtusk),
            ..Answers::default()
        },
    );

    let stack: Vec<_> = (runner.state().stack.iter())
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(stack, vec![communications, thragtusk]);
}

/// The total cost is locked in before it is paid (CR 601.2f), so Baral's
/// reduction still applies when Baral is the creature returned.
#[test]
fn returned_cost_reducer_still_reduces_the_cost() {
    let (mut runner, communications, baral) =
        communications_board(main_phase(), 2, "Baral, Chief of Compliance");
    assert!(offered(&runner, communications));

    beam_cast(
        &mut runner,
        communications,
        &Answers {
            returned: Some(baral),
            ..Answers::default()
        },
    );

    assert_eq!(zone(&runner, baral), Zone::Hand);
    assert_eq!(zone(&runner, communications), Zone::Stack);
}

/// Lier gives Open Communications flashback {U} beside its own beam me up.
/// Choosing flashback pays {U} and returns nothing (CR 118.9a).
#[test]
fn granted_flashback_beside_beam_me_up_returns_nothing() {
    let (mut runner, communications, lier) =
        communications_board(main_phase(), 3, "Lier, Disciple of the Drowned");

    announce(&mut runner, communications);
    let WaitingFor::CastingVariantChoice { options, .. } = runner.state().waiting_for.clone()
    else {
        panic!("a menu, got {:?}", runner.state().waiting_for);
    };
    let menu: Vec<_> = options
        .iter()
        .map(|o| (o.variant, o.mana_cost.clone(), o.additional_cost.is_some()))
        .collect();
    let flashback = (
        CastingVariant::Flashback,
        cost(0, &[ManaCostShard::Blue]),
        false,
    );
    assert_eq!(menu.len(), 2);
    assert!(menu.contains(&(
        CastingVariant::BeamMeUp,
        cost(2, &[ManaCostShard::Blue]),
        true
    )));
    let index = (menu.iter().position(|option| *option == flashback)).expect("flashback {U}");
    runner
        .act(GameAction::ChooseCastingVariant { index })
        .expect("flashback is chosen");

    assert_eq!(runner.state().waiting_for.variant_name(), "Priority");
    assert_eq!(zone(&runner, lier), Zone::Battlefield);
    let tapped = (runner.state().battlefield.iter())
        .filter(|id| runner.state().objects[id].tapped)
        .count();
    assert_eq!(tapped, 1);
    resolve_all(&mut runner);
    assert_eq!(zone(&runner, communications), Zone::Exile);
}

/// `spell` in P0's graveyard and `permanents` under P0's control.
fn graveyard_board(spell: &str, permanents: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let permanents = permanents
        .iter()
        .map(|name| add(&mut scenario, P0, name, Zone::Battlefield))
        .collect();
    let spell = add(&mut scenario, P0, spell, Zone::Graveyard);
    (scenario.build(), spell, permanents)
}

/// Makes the offered cast of `spell` up to its first prompt.
fn cast_as_offered(runner: &mut GameRunner, spell: ObjectId) {
    let cast = offered_cast(runner, spell).expect("the cast is offered");
    runner.act(cast).expect("the cast is announced");
}

/// Returns `creature`, the only choice, which puts `spell` on the stack.
fn return_only_choice(runner: &mut GameRunner, creature: ObjectId, spell: ObjectId) {
    assert_eq!(return_prompt(runner), Some(vec![creature]));
    runner
        .act(GameAction::SelectCards {
            cards: vec![creature],
        })
        .expect("the creature is returned");
    assert_eq!(zone(runner, creature), Zone::Hand);
    assert_eq!(zone(runner, spell), Zone::Stack);
}

/// Pattern Buffer Preservation costs {1}{B} and the return of a creature. Blood
/// Pet can't be both sacrificed for {B} and returned (CR 601.2g + CR 601.2h).
#[test]
fn blood_pet_is_not_both_mana_and_the_return() {
    let card = "Pattern Buffer Preservation";
    let (runner, spell, _) = graveyard_board(card, &["Swamp", "Blood Pet"]);
    assert!(!offered(&runner, spell), "Blood Pet would pay twice");

    let (mut runner, spell, ids) = graveyard_board(card, &["Swamp", "Swamp", "Blood Pet"]);
    cast_as_offered(&mut runner, spell);
    return_only_choice(&mut runner, ids[2], spell);
}

/// Beside another creature, Blood Pet may pay {B} and the other one returns.
#[test]
fn blood_pet_pays_mana_when_another_creature_returns() {
    let (mut runner, spell, ids) = graveyard_board(
        "Pattern Buffer Preservation",
        &["Swamp", "Blood Pet", "Grizzly Bears"],
    );
    let (pet, bears) = (ids[1], ids[2]);
    cast_as_offered(&mut runner, spell);
    sacrifice_to(&mut runner, pet, pet);
    confirm_payment(&mut runner);
    return_only_choice(&mut runner, bears, spell);
}

/// [`graveyard_board`] with `lands`, `others` and an Ether that Ensoul Artifact
/// makes a creature.
fn ensouled_ether_board(
    lands: &[&str],
    others: &[&str],
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let permanents = [&["Ether", "Ensoul Artifact"], lands, others].concat();
    let (runner, spell, ids) = graveyard_board("Pattern Buffer Preservation", &permanents);
    assert_ensouled(&runner, ids[0], ids[1]);
    (runner, spell, ids[0], ids[2 + lands.len()..].to_vec())
}

fn assert_ensouled(runner: &GameRunner, ether: ObjectId, ensoul: ObjectId) {
    assert_attached(runner, (ether, ensoul));
    let types = &runner.state().objects[&ether].card_types.core_types;
    assert!(types.contains(&CoreType::Creature), "{types:?}");
}

/// Ether's {U} costs "{T}, Exile this artifact". Ensouled, it can't be both
/// exiled for that mana and returned (CR 118.3 + CR 601.2g-h).
#[test]
fn ensouled_ether_is_not_both_mana_and_the_return() {
    let (runner, spell, ..) = ensouled_ether_board(&["Swamp"], &[]);
    assert!(!offered(&runner, spell), "Ether would pay twice");

    let (mut runner, spell, ether, _) = ensouled_ether_board(&["Swamp", "Swamp"], &[]);
    cast_as_offered(&mut runner, spell);
    return_only_choice(&mut runner, ether, spell);
}

/// Beside another creature, Ether may pay {1} and the other one returns.
#[test]
fn ensouled_ether_pays_mana_when_another_creature_returns() {
    let (mut runner, spell, ether, others) = ensouled_ether_board(&["Swamp"], &["Grizzly Bears"]);
    cast_as_offered(&mut runner, spell);
    return_only_choice(&mut runner, others[0], spell);
    assert_eq!(zone(&runner, ether), Zone::Exile);
}

/// Elder Deep-Fiend's emerge cost {5}{U}{U} is {1}{U}{U} beside the sacrifice
/// of Ether, whose own {U} can't pay any of it.
#[test]
fn ensouled_ether_is_not_both_mana_and_the_emerge_sacrifice() {
    let board = |islands: usize| {
        let mut scenario = main_phase();
        let ether = add(&mut scenario, P0, "Ether", Zone::Battlefield);
        let ensoul = add(&mut scenario, P0, "Ensoul Artifact", Zone::Battlefield);
        add_n(&mut scenario, P0, "Island", islands);
        let fiend = add(&mut scenario, P0, "Elder Deep-Fiend", Zone::Hand);
        let runner = scenario.build();
        assert_ensouled(&runner, ether, ensoul);
        offered(&runner, fiend)
    };

    assert!(!board(2), "Ether would pay twice");
    assert!(board(3));
}

/// A land with "{T}, Remove a counter from this land: Add mana. If there are no
/// counters of that kind on this land, sacrifice it.", and the kind.
type CounterLand = (&'static str, &'static str);
const MINE: CounterLand = ("Gemstone Mine", "mining");
const SKERRY: CounterLand = ("Saprazzan Skerry", "depletion");
const COMMUNICATIONS: (&str, Zone) = ("Open Communications", Zone::Graveyard);

struct CounterLandBoard {
    runner: GameRunner,
    spell: ObjectId,
    land: ObjectId,
    islands: Vec<ObjectId>,
    others: Vec<ObjectId>,
    kind: CounterType,
}

impl CounterLandBoard {
    /// `spell` in `zone`, `islands` Islands, `others`, and `land` with `counters`
    /// counters left, which Nissa's +1 has made a creature.
    fn new(
        (land, kind): CounterLand,
        counters: u32,
        islands: usize,
        others: &[&str],
        (spell, zone): (&str, Zone),
    ) -> Self {
        let mut scenario = main_phase();
        let islands = add_n(&mut scenario, P0, "Island", islands);
        let land = add(&mut scenario, P0, land, Zone::Battlefield);
        let nissa = "Nissa, Who Shakes the World";
        let nissa = add(&mut scenario, P0, nissa, Zone::Battlefield);
        let others = (others.iter())
            .map(|name| add(&mut scenario, P0, name, Zone::Battlefield))
            .collect();
        let spell = add(&mut scenario, P0, spell, zone);
        let mut runner = scenario.build();
        let kind = CounterType::Generic(kind.to_string());
        let object = runner.state_mut().objects.get_mut(&land).unwrap();
        (object.counters_mut(Reader::Outside)).insert(kind.clone(), counters);
        runner.activate(nissa, 0).target_object(land).resolve();
        let object = &runner.state().objects[&land];
        assert!(object.card_types.core_types.contains(&CoreType::Creature));
        let board = Self {
            runner,
            spell,
            land,
            islands,
            others,
            kind,
        };
        board.assert_land(counters, false);
        board
    }

    fn offered(&self) -> bool {
        offered(&self.runner, self.spell)
    }

    fn cast(&mut self) {
        cast_as_offered(&mut self.runner, self.spell);
    }

    /// The counters left and the tapped state show whether the land paid mana.
    fn assert_land(&self, counters: u32, tapped: bool) {
        let land = &self.runner.state().objects[&self.land];
        let left = land.counters(Reader::Outside).get(&self.kind).copied();
        assert_eq!((left.unwrap_or(0), land.tapped), (counters, tapped));
    }

    fn return_land(&mut self) {
        return_only_choice(&mut self.runner, self.land, self.spell);
    }
}

/// Gemstone Mine is sacrificed as its ability resolves when that removed the
/// last mining counter, so then it can't pay {1} of {2}{U} and also be returned
/// (CR 118.3 + CR 601.2g-h + CR 605.3b).
#[test]
fn gemstone_mine_on_its_last_counter_is_not_both_mana_and_the_return() {
    let board = CounterLandBoard::new(MINE, 1, 2, &[], COMMUNICATIONS);
    assert!(!board.offered(), "the Mine would pay twice");

    let mut two_counters = CounterLandBoard::new(MINE, 2, 2, &[], COMMUNICATIONS);
    two_counters.cast();
    two_counters.assert_land(1, true);
    two_counters.return_land();

    let mut third_island = CounterLandBoard::new(MINE, 1, 3, &[], COMMUNICATIONS);
    third_island.cast();
    third_island.assert_land(1, false);
    third_island.return_land();
}

/// Krark-Clan Ironworks can sacrifice itself for {C}{C}, which the player
/// activates by hand, and the Mine would add {U}.
#[test]
fn gemstone_mine_on_its_last_counter_is_not_both_mana_by_hand_and_the_return() {
    let ironworks = &["Krark-Clan Ironworks"];
    let board = CounterLandBoard::new(MINE, 1, 0, ironworks, COMMUNICATIONS);
    assert!(!board.offered(), "the Mine would pay twice");

    let mut board = CounterLandBoard::new(MINE, 2, 0, ironworks, COMMUNICATIONS);
    board.cast();
    sacrifice_to(&mut board.runner, board.others[0], board.others[0]);
    confirm_payment(&mut board.runner);
    board.assert_land(1, true);
    board.return_land();
}

/// Beside another creature, the Mine may pay with its last counter and the other
/// creature returns.
#[test]
fn gemstone_mine_on_its_last_counter_pays_when_another_creature_returns() {
    let mut board = CounterLandBoard::new(MINE, 1, 2, &["Grizzly Bears"], COMMUNICATIONS);
    board.cast();
    return_only_choice(&mut board.runner, board.others[0], board.spell);
    assert_eq!(zone(&board.runner, board.land), Zone::Graveyard);
}

/// Overabundance adds the second mana of {1}{G} and deals P0 1 damage, and P0
/// orders Furnace of Rath and Urza's Armor over it. That question doesn't change
/// whether the Mine sacrifices itself (CR 118.3 + CR 601.2g-h + CR 605.3b).
#[test]
fn gemstone_mine_whose_tap_asks_for_an_order_is_judged_by_its_own_counters() {
    let others = &["Overabundance", "Furnace of Rath", "Urza's Armor"];
    let frontier = ("Final Frontier", Zone::Graveyard);
    let mut board = CounterLandBoard::new(MINE, 2, 0, others, frontier);
    assert!(board.offered(), "the Mine stays with a counter left");
    board.cast();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &board.runner.state().waiting_for
    else {
        panic!("P0 orders the two: {:?}", board.runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    let index = (candidates.iter())
        .position(|candidate| candidate.source_id == board.others[2])
        .expect("Urza's Armor is offered");
    (board.runner)
        .act(GameAction::ChooseReplacement { index })
        .expect("Urza's Armor prevents the 1 damage first");
    assert_eq!(board.runner.life(P0), 20);
    board.assert_land(1, true);
    board.return_land();
    resolve_all(&mut board.runner);
    assert_eq!(zone(&board.runner, board.spell), Zone::Exile);

    let board = CounterLandBoard::new(MINE, 1, 0, others, frontier);
    assert!(!board.offered(), "the Mine would pay twice");
}

/// The creature equipped with Assault Suit can't be sacrificed, so the Mine
/// stays after paying with its last counter and can be returned (CR 101.2).
#[test]
fn gemstone_mine_that_cannot_be_sacrificed_is_both_mana_and_the_return() {
    let mut board = CounterLandBoard::new(MINE, 1, 2, &["Assault Suit"], COMMUNICATIONS);
    assert!(!board.offered(), "the unequipped Mine would pay twice");

    let suit = board.others[0];
    for _ in 0..3 {
        let mana = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
        board.runner.state_mut().add_mana_to_pool(P0, mana);
    }
    (board.runner.activate(suit, 0))
        .target_object(board.land)
        .resolve();
    assert_attached(&board.runner, (board.land, suit));
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 0);

    board.cast();
    board.assert_land(0, true);
    board.return_land();
    resolve_all(&mut board.runner);
    assert_eq!(zone(&board.runner, board.spell), Zone::Exile);
}

/// Elder Deep-Fiend's emerge cost stays {5}{U}{U} beside the sacrifice of a land.
#[test]
fn gemstone_mine_on_its_last_counter_is_not_both_mana_and_the_emerge_sacrifice() {
    let fiend = ("Elder Deep-Fiend", Zone::Hand);
    let board = CounterLandBoard::new(MINE, 1, 6, &[], fiend);
    assert!(!board.offered(), "the Mine would pay twice");

    let mut board = CounterLandBoard::new(MINE, 2, 6, &[], fiend);
    board.cast();
    (board.runner)
        .act(GameAction::SelectCards {
            cards: vec![board.land],
        })
        .expect("the Mine is sacrificed");
    assert_eq!(zone(&board.runner, board.land), Zone::Graveyard);
    assert_eq!(zone(&board.runner, board.spell), Zone::Stack);
}

/// Saprazzan Skerry adds {U}{U}. Beside three Islands, automatic payment leaves
/// the mana to the player, who taps the Islands and returns the Skerry.
#[test]
fn depletion_land_on_its_last_counter_is_not_both_mana_and_the_return() {
    let board = CounterLandBoard::new(SKERRY, 1, 1, &[], COMMUNICATIONS);
    assert!(!board.offered(), "the Skerry would pay twice");

    let mut board = CounterLandBoard::new(SKERRY, 1, 3, &[], COMMUNICATIONS);
    board.cast();
    for island in board.islands.clone() {
        tap_land(&mut board.runner, island);
    }
    confirm_payment(&mut board.runner);
    board.assert_land(1, false);
    board.return_land();
}

/// Open Communications costs {2}{U}: with one Island, Ashnod's Altar needs a
/// creature for {C}{C} and the return needs another.
#[test]
fn ashnods_altar_needs_a_creature_beside_the_returned_one() {
    let card = "Open Communications";
    let (runner, spell, _) = graveyard_board(card, &["Island", "Ashnod's Altar", "Grizzly Bears"]);
    assert!(!offered(&runner, spell), "the Bears would pay twice");

    let (mut runner, spell, ids) = graveyard_board(
        card,
        &["Island", "Ashnod's Altar", "Grizzly Bears", "Hill Giant"],
    );
    let (altar, bears, giant) = (ids[1], ids[2], ids[3]);
    cast_as_offered(&mut runner, spell);
    sacrifice_to(&mut runner, altar, bears);
    confirm_payment(&mut runner);
    return_only_choice(&mut runner, giant, spell);
}

/// Ark of Hunger lets its controller play the milled card for {1}{B}, which
/// Blood Pet can help pay. Beam me up joins that option only when the return is
/// payable as well.
#[test]
fn unpayable_beam_me_up_is_not_a_casting_option() {
    let announced = |swamps: usize| {
        let mut scenario = main_phase();
        add_n(&mut scenario, P0, "Swamp", swamps);
        let pet = add(&mut scenario, P0, "Blood Pet", Zone::Battlefield);
        let ark = add(&mut scenario, P0, "Ark of Hunger", Zone::Battlefield);
        let card = "Pattern Buffer Preservation";
        let spell = add(&mut scenario, P0, card, Zone::Library);
        let mut runner = scenario.build();
        runner.activate(ark, 0).resolve();
        assert_eq!(zone(&runner, spell), Zone::Graveyard);
        cast_as_offered(&mut runner, spell);
        (runner, spell, pet)
    };

    let (runner, _, _) = announced(2);
    let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
        panic!("a menu, got {:?}", runner.state().waiting_for);
    };
    let variants: Vec<_> = options.iter().map(|option| option.variant).collect();
    assert_eq!(variants.len(), 2, "{variants:?}");
    assert!(variants.contains(&CastingVariant::BeamMeUp));

    let (mut runner, spell, pet) = announced(1);
    assert_ne!(
        runner.state().waiting_for.variant_name(),
        "CastingVariantChoice"
    );
    sacrifice_to(&mut runner, pet, pet);
    confirm_payment(&mut runner);
    assert_eq!(runner.state().waiting_for.variant_name(), "Priority");
    let entry = (runner.state().stack.iter())
        .find(|entry| entry.id == spell)
        .expect("the spell is cast");
    assert!(matches!(
        entry.kind,
        StackEntryKind::Spell {
            casting_variant: CastingVariant::Normal,
            ..
        }
    ));
}

/// Cabal Therapy's flashback cost is the sacrifice of a creature. With Thalia's
/// {1}, Blood Pet can't pay both parts (CR 118.10).
#[test]
fn flashback_sacrifice_is_judged_beside_the_mana() {
    let board = |permanents: &[&str]| {
        let mut scenario = main_phase();
        for name in permanents {
            add(&mut scenario, P0, name, Zone::Battlefield);
        }
        let thalia = "Thalia, Guardian of Thraben";
        add(&mut scenario, P1, thalia, Zone::Battlefield);
        let therapy = add(&mut scenario, P0, "Cabal Therapy", Zone::Graveyard);
        offered(&scenario.build(), therapy)
    };

    assert!(!board(&["Blood Pet"]), "Blood Pet would pay twice");
    assert!(board(&["Blood Pet", "Grizzly Bears"]));
    assert!(board(&["Swamp", "Blood Pet"]));
}

/// Trinisphere makes the mana part {3}: Krark-Clan Ironworks sacrifices the
/// Relic and then itself, which leaves the creature for the flashback, whether it
/// can make mana (Blood Pet) or not (CR 601.2g).
#[test]
fn ironworks_used_twice_leaves_the_creature_for_flashback() {
    let board = |creature: &str, artifacts: &[&str]| {
        let permanents = [&[creature], artifacts].concat();
        trinisphere_therapy(&permanents)
    };
    for creature in ["Blood Pet", "Grizzly Bears"] {
        let (runner, therapy, _) = board(creature, &["Krark-Clan Ironworks"]);
        assert!(!offered(&runner, therapy), "two mana can't pay {{3}}");

        let (mut runner, therapy, ids) =
            board(creature, &["Krark-Clan Ironworks", "Darksteel Relic"]);
        let (creature, ironworks, relic) = (ids[0], ids[1], ids[2]);
        cast_as_offered(&mut runner, therapy);
        choose_flashback_sacrifice(&mut runner, creature);
        sacrifice_to(&mut runner, ironworks, relic);
        sacrifice_to(&mut runner, ironworks, ironworks);
        assert_eq!(zone(&runner, creature), Zone::Battlefield);
        confirm_payment(&mut runner);
        assert_eq!(zone(&runner, creature), Zone::Graveyard);
        assert_eq!(zone(&runner, therapy), Zone::Stack);
    }
}

/// Cabal Therapy in P0's graveyard and `permanents`, under P1's Trinisphere.
fn trinisphere_therapy(permanents: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let permanents = (permanents.iter())
        .map(|name| add(&mut scenario, P0, name, Zone::Battlefield))
        .collect();
    add(&mut scenario, P1, "Trinisphere", Zone::Battlefield);
    let therapy = add(&mut scenario, P0, "Cabal Therapy", Zone::Graveyard);
    (scenario.build(), therapy, permanents)
}

/// Targets the opponent with an announced Cabal Therapy and chooses `creature`
/// for its flashback cost.
fn choose_flashback_sacrifice(runner: &mut GameRunner, creature: ObjectId) {
    choose_target(runner, TargetRef::Player(P1));
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PayCost { kind: PayCostKind::Sacrifice, choices, .. }
            if choices.contains(&creature)
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![creature],
        })
        .expect("the creature is chosen for the flashback cost");
}

fn choose_target(runner: &mut GameRunner, target: TargetRef) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("the target is chosen");
}

/// Open Communications in the graveyard. P0's only creature is Grizzly Bears,
/// with `auras` of P0's Marooned on it, each made an artifact by its own
/// Liquimetal Torque if `torque` is.
struct MaroonedBoard {
    runner: GameRunner,
    spell: ObjectId,
    bears: ObjectId,
    marooned: Vec<ObjectId>,
    islands: Vec<ObjectId>,
    ironworks: Option<ObjectId>,
}

impl MaroonedBoard {
    fn new(auras: usize, torque: bool, islands: usize, ironworks: bool) -> Self {
        Self::taxed(0, auras, torque, islands, ironworks)
    }

    /// [`Self::new`] beside `taxes` of P1's Sphere of Resistance.
    fn taxed(taxes: usize, auras: usize, torque: bool, islands: usize, ironworks: bool) -> Self {
        let mut scenario = main_phase();
        let bears = add(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
        let marooned = add_n(&mut scenario, P0, "Marooned", auras);
        let islands = add_n(&mut scenario, P0, "Island", islands);
        let torques = add_n(&mut scenario, P0, "Liquimetal Torque", auras);
        let ironworks = add_n(
            &mut scenario,
            P0,
            "Krark-Clan Ironworks",
            usize::from(ironworks),
        );
        add(&mut scenario, P0, "Island", Zone::Library);
        let spell = add(&mut scenario, P0, "Open Communications", Zone::Graveyard);
        for _ in 0..taxes {
            add(&mut scenario, P1, "Sphere of Resistance", Zone::Battlefield);
        }
        let mut runner = scenario.build();
        for (&aura, &source) in marooned.iter().zip(&torques) {
            assert_attached(&runner, (bears, aura));
            // Either way the Torque is tapped and gives no mana later.
            let index = usize::from(torque);
            let activation = runner.activate(source, index);
            if torque {
                activation.target_object(aura).resolve();
            } else {
                activation.resolve();
            }
            let object = &runner.state().objects[&aura];
            assert_eq!(
                object.card_types.core_types.contains(&CoreType::Artifact),
                torque
            );
            assert!(runner.state().objects[&source].tapped);
        }
        for player in &mut runner.state_mut().players {
            player.mana_pool.clear();
        }
        Self {
            runner,
            spell,
            bears,
            marooned,
            islands,
            ironworks: ironworks.first().copied(),
        }
    }

    fn offered(&self) -> bool {
        offered(&self.runner, self.spell)
    }

    /// Makes the offered cast, which leaves mana abilities to the player because
    /// the only creature can't be returned yet.
    fn open_window(&mut self) {
        cast_as_offered(&mut self.runner, self.spell);
        assert!(matches!(
            self.runner.state().waiting_for,
            WaitingFor::ManaPayment { .. } | WaitingFor::ManaSourceSelection { .. }
        ));
    }

    /// Sacrifices `aura` to Ironworks, which the AI's candidates include.
    fn sacrifice(&mut self, aura: ObjectId) {
        let ironworks = self.ironworks.expect("an Ironworks");
        let candidates = validated_candidate_actions(self.runner.state());
        assert!(candidates.iter().any(|candidate| match &candidate.action {
            GameAction::ActivateAbility { source_id, .. } => *source_id == ironworks,
            GameAction::ActivateManaSource { selection } => {
                selection.source.object_id == ironworks
            }
            _ => false,
        }));
        sacrifice_to(&mut self.runner, ironworks, aura);
    }

    fn return_and_resolve(&mut self) {
        confirm_payment(&mut self.runner);
        return_only_choice(&mut self.runner, self.bears, self.spell);
        resolve_all(&mut self.runner);
        assert_eq!(zone(&self.runner, self.spell), Zone::Exile);
        assert_eq!(zone(&self.runner, self.bears), Zone::Hand);
    }
}

/// Marooned, made an artifact, is sacrificed for mana before the return is paid,
/// so the Bears can be returned then (CR 601.2g + CR 601.2h).
#[test]
fn marooned_sacrificed_for_mana_frees_its_creature() {
    let mut board = MaroonedBoard::new(1, true, 1, true);
    board.open_window();
    assert!(board.runner.state().objects[&board.islands[0]].tapped);
    board.sacrifice(board.marooned[0]);
    board.return_and_resolve();
}

/// Each of two Marooned has to go, and their mana pays a cost of {2}{U}, {3}{U} or
/// {4}{U}.
#[test]
fn two_marooned_sacrificed_for_mana_free_their_creature() {
    for taxes in 0..=2 {
        let mut board = MaroonedBoard::taxed(taxes, 2, true, 1, true);
        board.open_window();
        assert!(board.runner.state().objects[&board.islands[0]].tapped);
        for aura in board.marooned.clone() {
            board.sacrifice(aura);
        }
        board.return_and_resolve();
    }
}

/// A Marooned that no mana ability can remove keeps the cast from being offered.
#[test]
fn marooned_that_stays_keeps_the_cast_from_being_offered() {
    assert!(!MaroonedBoard::new(1, false, 1, true).offered());
    assert!(!MaroonedBoard::new(1, false, 3, true).offered());
    assert!(!MaroonedBoard::new(1, true, 3, false).offered());
}

/// Three Islands could pay on their own, but then Marooned would stay.
#[test]
fn lands_do_not_pay_past_the_window_that_frees_the_creature() {
    let mut board = MaroonedBoard::new(1, true, 3, true);
    board.open_window();
    board.sacrifice(board.marooned[0]);
    tap_land(&mut board.runner, board.islands[0]);
    board.return_and_resolve();

    let mut board = MaroonedBoard::new(1, true, 3, true);
    board.open_window();
    for island in board.islands.clone() {
        tap_land(&mut board.runner, island);
    }
    let events = confirm_payment(&mut board.runner);
    assert_cast_reversed(&board.runner, board.spell, &events);
    assert_eq!(zone(&board.runner, board.bears), Zone::Battlefield);
}

/// Only a permanent that forbids paying a cost starts the search for a sacrifice
/// that frees the return; Helm of Awakening has another static ability.
#[test]
fn an_unrelated_static_copies_no_boards() {
    let copies = |permanents: &[&str]| {
        let (runner, spell, _) = graveyard_board("Open Communications", permanents);
        perf_counters::reset();
        assert!(!offered(&runner, spell), "no creature to return");
        perf_counters::snapshot().state_clone_for_legality
    };
    let without = copies(&["Krark-Clan Ironworks", "Island", "Island", "Island"]);
    let with = copies(&[
        "Krark-Clan Ironworks",
        "Helm of Awakening",
        "Island",
        "Island",
        "Island",
    ]);
    assert_eq!(with, without);

    let marooned = MaroonedBoard::new(1, true, 3, true);
    perf_counters::reset();
    assert!(marooned.offered());
    assert!(perf_counters::snapshot().state_clone_for_legality > without);
}

fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    let state = runner.state();
    let battlefield = state.battlefield.iter().copied();
    battlefield
        .filter(|id| state.objects[id].is_token)
        .collect()
}

/// Federation Resupply in the graveyard, whose beam me up cost is {3}{W}, with a
/// Plains, Krark-Clan Ironworks and Myr Battlesphere, whose own trigger made the
/// Myr; all but `myr` of them are gone.
struct BattlesphereBoard {
    runner: GameRunner,
    spell: ObjectId,
    sphere: ObjectId,
    plains: ObjectId,
    ironworks: ObjectId,
}

impl BattlesphereBoard {
    fn new(myr: usize) -> Self {
        let mut scenario = main_phase();
        let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
        let ironworks = add(&mut scenario, P0, "Krark-Clan Ironworks", Zone::Battlefield);
        let sphere = add(&mut scenario, P0, "Myr Battlesphere", Zone::Hand);
        let spell = add(&mut scenario, P0, "Federation Resupply", Zone::Graveyard);
        let colorless = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(P0, vec![colorless; 7]);
        let mut runner = scenario.build();
        runner.cast(sphere).resolve();
        resolve_all(&mut runner);
        assert_eq!(tokens(&runner).len(), 4);
        for token in tokens(&runner).into_iter().skip(myr) {
            sacrifice_to(&mut runner, ironworks, token);
        }
        runner.state_mut().players[0].mana_pool.clear();
        assert_eq!(tokens(&runner).len(), myr);
        Self {
            runner,
            spell,
            sphere,
            plains,
            ironworks,
        }
    }

    /// Sacrifices `fuel` to Ironworks and returns the Battlesphere.
    fn pay_and_resolve(&mut self, fuel: [ObjectId; 2]) {
        for artifact in fuel {
            sacrifice_to(&mut self.runner, self.ironworks, artifact);
        }
        tap_if_untapped(&mut self.runner, self.plains);
        confirm_payment(&mut self.runner);
        return_one(&mut self.runner, self.sphere, self.spell);
        resolve_all(&mut self.runner);
        assert_eq!(zone(&self.runner, self.spell), Zone::Exile);
        assert_eq!(zone(&self.runner, self.sphere), Zone::Hand);
    }
}

/// Returns `creature`, one of the choices, which puts `spell` on the stack.
fn return_one(runner: &mut GameRunner, creature: ObjectId, spell: ObjectId) {
    let choices = return_prompt(runner).expect("a creature is returned");
    assert!(choices.contains(&creature));
    runner
        .act(GameAction::SelectCards {
            cards: vec![creature],
        })
        .expect("the creature is returned");
    assert_eq!(zone(runner, spell), Zone::Stack);
}

/// Two Myr give {C}{C}{C}{C} and the Plains {W}, so the Battlesphere can be
/// returned (CR 601.2g + CR 601.2h), in the offered payment mode and in `Auto`.
#[test]
fn ironworks_used_twice_leaves_the_battlesphere_to_return() {
    let announcements: [fn(&mut GameRunner, ObjectId); 2] = [cast_as_offered, announce];
    for announce in announcements {
        let mut board = BattlesphereBoard::new(4);
        assert!(offered(&board.runner, board.spell));
        announce(&mut board.runner, board.spell);
        let myr = tokens(&board.runner);
        board.pay_and_resolve([myr[0], myr[1]]);
    }
}

/// Ironworks can sacrifice itself last, so one Myr is enough and none is not.
#[test]
fn ironworks_counts_no_mana_from_the_returned_battlesphere() {
    let board = BattlesphereBoard::new(0);
    assert!(!offered(&board.runner, board.spell));

    let mut board = BattlesphereBoard::new(1);
    cast_as_offered(&mut board.runner, board.spell);
    let fuel = [tokens(&board.runner)[0], board.ironworks];
    board.pay_and_resolve(fuel);
}

/// Two activations of Ashnod's Altar need two creatures beside the returned one.
#[test]
fn ashnods_altar_counts_no_mana_from_the_returned_creature() {
    let board = |bears: usize| {
        let bears = vec!["Grizzly Bears"; bears];
        let permanents = [&["Plains", "Ashnod's Altar"], &bears[..]].concat();
        graveyard_board("Federation Resupply", &permanents)
    };
    let (runner, spell, _) = board(2);
    assert!(!offered(&runner, spell));

    let (mut runner, spell, ids) = board(3);
    cast_as_offered(&mut runner, spell);
    for bears in &ids[2..4] {
        sacrifice_to(&mut runner, ids[1], *bears);
    }
    confirm_payment(&mut runner);
    return_only_choice(&mut runner, ids[4], spell);
}

/// Boarding Action costs {2}{R}: a Mountain and 6 life paid to Treasonous Ogre,
/// which is then returned (CR 119.4).
#[test]
fn treasonous_ogre_pays_as_often_as_its_controllers_life_allows() {
    let board = |life: i32| {
        let permanents = ["Mountain", "Treasonous Ogre"];
        let (mut runner, spell, ids) = graveyard_board("Boarding Action", &permanents);
        runner.state_mut().players[0].life = life;
        (runner, spell, ids)
    };
    let (runner, spell, _) = board(5);
    assert!(!offered(&runner, spell));

    let (mut runner, spell, ids) = board(7);
    let (mountain, ogre) = (ids[0], ids[1]);
    assert!(matches!(
        offered_cast(&runner, spell),
        Some(GameAction::CastSpell {
            payment_mode: CastPaymentMode::Auto,
            ..
        })
    ));
    cast_as_offered(&mut runner, spell);
    activate_for_mana(&mut runner, ogre);
    activate_for_mana(&mut runner, ogre);
    tap_if_untapped(&mut runner, mountain);
    confirm_payment(&mut runner);
    return_only_choice(&mut runner, ogre, spell);
    assert_eq!(runner.state().players[0].life, 1);
}

/// The Ogre pays all of Trinisphere's {3} beside a flashback sacrifice.
#[test]
fn treasonous_ogre_pays_beside_the_flashback_sacrifice() {
    let (mut runner, therapy, ids) = trinisphere_therapy(&["Treasonous Ogre", "Grizzly Bears"]);
    cast_as_offered(&mut runner, therapy);
    choose_flashback_sacrifice(&mut runner, ids[1]);
    for _ in 0..3 {
        activate_for_mana(&mut runner, ids[0]);
    }
    confirm_payment(&mut runner);
    assert_eq!(zone(&runner, ids[1]), Zone::Graveyard);
    assert_eq!(zone(&runner, therapy), Zone::Stack);
    assert_eq!(runner.state().players[0].life, 11);
}

fn choose_color(runner: &mut GameRunner, color: ManaType) {
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        })
        .expect("the color is chosen");
}

/// Transporter Malfunction costs {3}{R}{R}{R}. The Plains pay {3}, so Phyrexian
/// Altar has to make each {R}, from creatures that aren't returned.
#[test]
fn phyrexian_altar_pays_each_colored_symbol_beside_the_return() {
    let board = |bears: usize| {
        let bears = vec!["Grizzly Bears"; bears];
        let permanents = [&["Plains"; 3], &["Phyrexian Altar"][..], &bears].concat();
        graveyard_board("Transporter Malfunction", &permanents)
    };
    let (runner, spell, _) = board(3);
    assert!(!offered(&runner, spell));

    let (mut runner, spell, ids) = board(4);
    cast_as_offered(&mut runner, spell);
    choose_target(&mut runner, TargetRef::Player(P1));
    for bears in &ids[4..7] {
        sacrifice_to(&mut runner, ids[3], *bears);
        choose_color(&mut runner, ManaType::Red);
    }
    for plains in &ids[..3] {
        tap_if_untapped(&mut runner, *plains);
    }
    confirm_payment(&mut runner);
    return_only_choice(&mut runner, ids[7], spell);
}

/// Terror of the Peaks adds a cost of 3 life once it is the target, and
/// Ironworks still pays Energize's {3}{U} beside the return.
#[test]
fn ironworks_pays_beside_the_return_and_an_imposed_cost() {
    let mut scenario = main_phase();
    let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
    let ironworks = add(&mut scenario, P0, "Krark-Clan Ironworks", Zone::Battlefield);
    let relic = add(&mut scenario, P0, "Darksteel Relic", Zone::Battlefield);
    let bears = add(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let terror = add(&mut scenario, P1, "Terror of the Peaks", Zone::Battlefield);
    let spell = add(&mut scenario, P0, "Energize", Zone::Graveyard);
    let mut runner = scenario.build();
    cast_as_offered(&mut runner, spell);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        choose_target(&mut runner, TargetRef::Object(terror));
    }
    sacrifice_to(&mut runner, ironworks, relic);
    sacrifice_to(&mut runner, ironworks, ironworks);
    tap_if_untapped(&mut runner, island);
    confirm_payment(&mut runner);
    return_only_choice(&mut runner, bears, spell);
    assert_eq!(runner.state().players[0].life, 17);
}

/// Elder Deep-Fiend emerges for {5}{U}{U} less the Bears' {2}. The Islands pay
/// {U}{U}, so Ironworks has to be used twice for {3} (CR 702.119a).
#[test]
fn ironworks_used_twice_pays_beside_the_emerge_sacrifice() {
    let board = |artifacts: &[&str]| {
        let permanents = [&["Island", "Island", "Grizzly Bears"], artifacts].concat();
        let mut scenario = main_phase();
        let ids: Vec<ObjectId> = (permanents.iter())
            .map(|name| add(&mut scenario, P0, name, Zone::Battlefield))
            .collect();
        let spell = add(&mut scenario, P0, "Elder Deep-Fiend", Zone::Hand);
        (scenario.build(), spell, ids)
    };
    let (runner, spell, _) = board(&["Krark-Clan Ironworks"]);
    assert!(!offered(&runner, spell));

    let (mut runner, spell, ids) = board(&["Krark-Clan Ironworks", "Darksteel Relic"]);
    cast_as_offered(&mut runner, spell);
    runner
        .act(GameAction::SelectCards {
            cards: vec![ids[2]],
        })
        .expect("the creature is sacrificed for the emerge cost");
    sacrifice_to(&mut runner, ids[3], ids[4]);
    sacrifice_to(&mut runner, ids[3], ids[3]);
    for island in &ids[..2] {
        tap_if_untapped(&mut runner, *island);
    }
    confirm_payment(&mut runner);
    assert_eq!(zone(&runner, ids[2]), Zone::Graveyard);
    assert_eq!(zone(&runner, spell), Zone::Stack);
}

/// `spell` in P0's graveyard with `yard`, `hand` in P0's hand, `permanents` under P0's
/// control and `theirs` under P1's.
struct FuelBoard {
    runner: GameRunner,
    spell: ObjectId,
    permanents: Vec<ObjectId>,
    hand: Vec<ObjectId>,
    yard: Vec<ObjectId>,
}

impl FuelBoard {
    fn new(spell: &str, permanents: &[&str]) -> Self {
        Self::with(spell, permanents, &[], &[], &[])
    }

    fn with(spell: &str, own: &[&str], theirs: &[&str], hand: &[&str], yard: &[&str]) -> Self {
        let mut scenario = main_phase();
        let mut put = |names: &[&str], player, zone| -> Vec<ObjectId> {
            let names = names.iter();
            names
                .map(|name| add(&mut scenario, player, name, zone))
                .collect()
        };
        let permanents = put(own, P0, Zone::Battlefield);
        put(theirs, P1, Zone::Battlefield);
        let hand = put(hand, P0, Zone::Hand);
        let yard = put(yard, P0, Zone::Graveyard);
        let spell = put(&[spell], P0, Zone::Graveyard)[0];
        Self {
            runner: scenario.build(),
            spell,
            permanents,
            hand,
            yard,
        }
    }

    fn offered(&self) -> bool {
        offered(&self.runner, self.spell)
    }

    /// Makes P0's permanents at `indices` summoning sick.
    fn sick(mut self, indices: &[usize]) -> Self {
        for index in indices {
            let object = self
                .runner
                .state_mut()
                .objects
                .get_mut(&self.permanents[*index]);
            object.expect("the creature exists").summoning_sick = true;
        }
        self
    }

    /// Activates mana ability `index` of `source`, paying with `fuel`, for `color`
    /// where there is a choice.
    fn activate(&mut self, source: ObjectId, index: usize, fuel: &[ObjectId], color: ManaType) {
        let runner = &mut self.runner;
        runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the mana ability is activated");
        if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
            let cards = fuel.to_vec();
            runner
                .act(GameAction::SelectCards { cards })
                .expect("the cost is paid");
        }
        let choice = match &runner.state().waiting_for {
            WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::Combination { .. },
                ..
            } => ManaChoice::Combination(vec![color; 2]),
            WaitingFor::ChooseManaColor { .. } => ManaChoice::SingleColor(color),
            _ => return,
        };
        runner
            .act(GameAction::ChooseManaColor { choice, count: 1 })
            .expect("the color is chosen");
    }

    /// Taps `lands`, confirms the payment and returns `creature`.
    fn finish(&mut self, lands: &[ObjectId], creature: ObjectId) {
        for land in lands {
            tap_if_untapped(&mut self.runner, *land);
        }
        confirm_payment(&mut self.runner);
        return_one(&mut self.runner, creature, self.spell);
        assert_eq!(zone(&self.runner, creature), Zone::Hand);
    }
}

/// Pentad Prism, cast with mana of one or two colors, has that many counters
/// (CR 702.44a), and an Island pays the rest of {2}{U}.
#[test]
fn pentad_prism_pays_with_each_of_its_counters() {
    for (second, counters) in [(ManaType::Blue, 1), (ManaType::Red, 2)] {
        let mut scenario = main_phase();
        let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
        let bears = add(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
        let prism = add(&mut scenario, P0, "Pentad Prism", Zone::Hand);
        let spell = add(&mut scenario, P0, "Open Communications", Zone::Graveyard);
        let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(P0, vec![mana(ManaType::Blue), mana(second)]);
        let mut runner = scenario.build();
        runner.cast(prism).resolve();
        assert_eq!(offered(&runner, spell), counters == 2);
        if counters < 2 {
            continue;
        }
        cast_as_offered(&mut runner, spell);
        for _ in 0..counters {
            activate_for_mana(&mut runner, prism);
            choose_color(&mut runner, ManaType::Blue);
        }
        tap_if_untapped(&mut runner, island);
        confirm_payment(&mut runner);
        return_only_choice(&mut runner, bears, spell);
    }
}

/// Workhorse pays {3} of {3}{W} with three counters and is then returned.
#[test]
fn workhorse_pays_with_its_counters_and_is_returned() {
    for used in [2, 1] {
        let mut scenario = main_phase();
        let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
        let horse = add(&mut scenario, P0, "Workhorse", Zone::Hand);
        let spell = add(&mut scenario, P0, "Federation Resupply", Zone::Graveyard);
        let colorless = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(P0, vec![colorless; 6]);
        let mut runner = scenario.build();
        runner.cast(horse).resolve();
        for _ in 0..used {
            activate_for_mana(&mut runner, horse);
        }
        runner.state_mut().players[0].mana_pool.clear();
        assert_eq!(offered(&runner, spell), used == 1);
        if used == 2 {
            continue;
        }
        cast_as_offered(&mut runner, spell);
        for _ in 0..3 {
            activate_for_mana(&mut runner, horse);
        }
        tap_if_untapped(&mut runner, plains);
        confirm_payment(&mut runner);
        return_only_choice(&mut runner, horse, spell);
    }
}

/// Birchlore Rangers tap two Elves for each mana, summoning sick or not, so an Island
/// and four Elves pay {2}{U}.
#[test]
fn birchlore_rangers_tap_summoning_sick_elves() {
    let sick_elves = |llanowar: usize| {
        let elves = vec!["Llanowar Elves"; llanowar];
        let permanents = [&["Island", "Birchlore Rangers"], &elves[..]].concat();
        let sick: Vec<usize> = (1..permanents.len()).collect();
        FuelBoard::new("Open Communications", &permanents).sick(&sick)
    };
    assert!(!sick_elves(2).offered());

    let mut board = sick_elves(3);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    board.activate(ids[1], 0, &ids[1..3], ManaType::Blue);
    board.activate(ids[1], 0, &ids[3..5], ManaType::Blue);
    board.finish(&ids[..1], ids[4]);
}

/// An Elf that taps for its own mana can't also be tapped for the Rangers.
#[test]
fn birchlore_rangers_count_no_elf_twice() {
    let board = FuelBoard::new(
        "Open Communications",
        &["Island", "Birchlore Rangers", "Llanowar Elves"],
    );
    assert!(!board.offered());
}

/// Urza taps any artifact for {U}, but Sol Ring's {T} is one tap.
#[test]
fn urza_does_not_tap_sol_ring_twice() {
    let urza = "Urza, Lord High Artificer";
    let board = FuelBoard::new("Open Communications", &[urza, "Sol Ring"]);
    assert!(!board.offered());

    let mut board = FuelBoard::new(
        "Open Communications",
        &[urza, "Sol Ring", "Darksteel Relic"],
    );
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    board.activate(ids[0], 0, &ids[2..], ManaType::Blue);
    if !board.runner.state().objects[&ids[1]].tapped {
        board.activate(ids[1], 0, &[], ManaType::Colorless);
    }
    board.finish(&[], ids[0]);
}

/// Relic of Legends taps for mana, or taps Urza, or is tapped by Urza: two mana.
#[test]
fn urza_and_relic_of_legends_tap_each_permanent_once() {
    let names = ["Urza, Lord High Artificer", "Relic of Legends", "Island"];
    let board = FuelBoard::new("Open Communications", &names[..2]);
    assert!(!board.offered());

    let mut board = FuelBoard::new("Open Communications", &names);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    board.activate(ids[1], 1, &ids[..1], ManaType::Blue);
    if !board.runner.state().objects[&ids[1]].tapped {
        board.activate(ids[0], 0, &ids[1..2], ManaType::Blue);
    }
    board.finish(&ids[2..], ids[0]);
}

/// Skirge Familiar pays {1}{B} with two cards, whose supply a second one shares.
#[test]
fn skirge_familiar_discards_each_card_once() {
    let board = |permanents: &[&str], hand: &[&str]| {
        FuelBoard::with("Pattern Buffer Preservation", permanents, &[], hand, &[])
    };
    assert!(!board(&["Skirge Familiar"], &["Shock"]).offered());
    assert!(!board(&["Skirge Familiar"; 2], &["Shock"]).offered());

    for familiars in 1..=2 {
        let mut board = board(&["Skirge Familiar"; 2][..familiars], &["Shock"; 2]);
        let (ids, hand, spell) = (board.permanents.clone(), board.hand.clone(), board.spell);
        cast_as_offered(&mut board.runner, spell);
        for card in hand {
            board.activate(ids[0], 0, &[card], ManaType::Black);
        }
        board.finish(&[], ids[0]);
    }
}

/// Cadaverous Bloom exiles two cards for the {4} of {3}{G}, or one short.
#[test]
fn cadaverous_bloom_exiles_each_card_once() {
    let board = |permanents: &[&str], cards: usize| {
        let hand = vec!["Shock"; cards];
        FuelBoard::with("Adversary by Algorithm", permanents, &[], &hand, &[])
    };
    let permanents = ["Cadaverous Bloom", "Grizzly Bears", "Skirge Familiar"];
    assert!(!board(&permanents[..2], 1).offered());
    assert!(
        !board(&permanents, 1).offered(),
        "one card is exiled or discarded"
    );

    let mut board = board(&permanents[..2], 2);
    let (ids, hand, spell) = (board.permanents.clone(), board.hand.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    if let WaitingFor::TargetSelection { .. } = board.runner.state().waiting_for {
        choose_target(&mut board.runner, TargetRef::Object(ids[1]));
    }
    for card in hand {
        board.activate(ids[0], 0, &[card], ManaType::Green);
    }
    board.finish(&[], ids[1]);
}

/// Titans' Nest exiles cards from the graveyard, but not the spell being cast.
#[test]
fn titans_nest_does_not_exile_the_spell() {
    let board = |yard: &[&str]| {
        let permanents = ["Island", "Titans' Nest", "Grizzly Bears"];
        FuelBoard::with("Open Communications", &permanents, &[], &[], yard)
    };
    assert!(!board(&["Shock"]).offered());

    let mut board = board(&["Shock"; 2]);
    let (ids, yard, spell) = (board.permanents.clone(), board.yard.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    for card in yard {
        board.activate(ids[1], 0, &[card], ManaType::Colorless);
    }
    board.finish(&ids[..1], ids[2]);
}

/// Two Ironworks have two artifacts between them, and beside Ashnod's Altar an
/// artifact creature is sacrificed to one of the two. Each board is offered at the most
/// mana it makes and refused one dearer (Sphere of Resistance).
#[test]
fn sacrifice_outlets_share_their_fuel() {
    let kci = "Krark-Clan Ironworks";
    let two_ironworks = ["Plains", kci, kci, "Grizzly Bears"];
    let altar = [
        "Plains",
        kci,
        "Ashnod's Altar",
        "Ornithopter",
        "Grizzly Bears",
    ];
    for (permanents, spheres) in [(&two_ironworks[..], 1), (&altar[..], 3)] {
        let board = |spheres: usize| {
            let theirs = vec!["Sphere of Resistance"; spheres];
            FuelBoard::with("Federation Resupply", permanents, &theirs, &[], &[])
        };
        assert!(!board(spheres + 1).offered(), "{permanents:?}");
        let mut board = board(spheres);
        let (ids, spell) = (board.permanents.clone(), board.spell);
        cast_as_offered(&mut board.runner, spell);
        for fuel in ids[2..ids.len() - 1].iter().chain([&ids[1]]) {
            sacrifice_to(&mut board.runner, ids[1], *fuel);
        }
        board.finish(&ids[..1], ids[ids.len() - 1]);
    }
}

/// {3}{R} beside Ashnod's Altar and Phyrexian Altar: one creature for {R}, two for {3}.
#[test]
fn two_altars_split_their_creatures_by_color() {
    let altars = ["Ashnod's Altar", "Phyrexian Altar"];
    let board = |bears: usize| {
        let permanents = [&altars[..], &vec!["Grizzly Bears"; bears]].concat();
        let theirs = ["Sphere of Resistance"];
        FuelBoard::with("Boarding Action", &permanents, &theirs, &[], &[])
    };
    assert!(!board(3).offered());

    let mut board = board(4);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    sacrifice_to(&mut board.runner, ids[1], ids[2]);
    choose_color(&mut board.runner, ManaType::Red);
    sacrifice_to(&mut board.runner, ids[0], ids[3]);
    sacrifice_to(&mut board.runner, ids[0], ids[4]);
    board.finish(&[], ids[5]);
}

/// Two Ogres pay from one life total, and none can be paid beside Platinum Emperion.
#[test]
fn treasonous_ogres_share_one_life_total() {
    let mut board = FuelBoard::new(
        "Boarding Action",
        &["Mountain", "Treasonous Ogre", "Treasonous Ogre"],
    );
    board.runner.state_mut().players[0].life = 6;
    assert!(board.offered());
    board.runner.state_mut().players[0].life = 5;
    assert!(!board.offered());

    let board = FuelBoard::new(
        "Boarding Action",
        &["Mountain", "Treasonous Ogre", "Platinum Emperion"],
    );
    assert!(!board.offered());
}

/// Transporter Malfunction costs {3}{R}{R}{R}. Blood Celebrant ("{B}, Pay 1 life: Add
/// one mana of any color.") makes one {R} of a Swamp's {B}, however much life there is.
#[test]
fn blood_celebrant_makes_one_red_mana_of_one_swamp() {
    let board = |mountains: usize| {
        let lands = [vec!["Mountain"; mountains], vec!["Plains"; 5 - mountains]].concat();
        let permanents = [&["Blood Celebrant", "Swamp"][..], &lands].concat();
        FuelBoard::new("Transporter Malfunction", &permanents)
    };
    for mountains in [0, 1] {
        assert!(!board(mountains).offered(), "{mountains} Mountains");
    }
    let mut board = board(2);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    choose_target(&mut board.runner, TargetRef::Player(P1));
    tap_if_untapped(&mut board.runner, ids[1]);
    board.activate(ids[0], 0, &[], ManaType::Red);
    board.finish(&ids[2..], ids[0]);
    assert_eq!(board.runner.state().players[0].life, 19);
}

/// Energize costs {3}{U} and, for Terror of the Peaks, 3 life beside the Ogre's 9.
#[test]
fn treasonous_ogre_leaves_the_life_an_imposed_cost_needs() {
    for life in [11, 13] {
        let own = ["Island", "Treasonous Ogre"];
        let mut board = FuelBoard::with("Energize", &own, &["Terror of the Peaks"], &[], &[]);
        board.runner.state_mut().players[0].life = life;
        let (ids, spell) = (board.permanents.clone(), board.spell);
        cast_as_offered(&mut board.runner, spell);
        for _ in 0..3 {
            board.activate(ids[1], 0, &[], ManaType::Red);
        }
        if life == 13 {
            board.finish(&ids[..1], ids[1]);
            assert_eq!(board.runner.state().players[0].life, 1);
        } else {
            tap_if_untapped(&mut board.runner, ids[0]);
            let events = confirm_payment(&mut board.runner);
            assert_cast_reversed(&board.runner, spell, &events);
        }
    }
}

/// Lands that pay the whole cost are tapped without a payment step.
#[test]
fn lands_alone_pay_beside_an_owed_permanent() {
    let therapy = ["Swamp", "Swamp", "Swamp", "Grizzly Bears"];
    let communications = ["Island", "Island", "Island", "Grizzly Bears"];
    for (spell, permanents, theirs, expected) in [
        (
            "Cabal Therapy",
            therapy,
            &["Trinisphere"][..],
            &["TargetSelection", "PayCost"][..],
        ),
        ("Open Communications", communications, &[], &["PayCost"]),
    ] {
        let mut board = FuelBoard::with(spell, &permanents, theirs, &[], &[]);
        let cast = offered_cast(&board.runner, board.spell).expect("the cast is offered");
        assert!(matches!(
            cast,
            GameAction::CastSpell {
                payment_mode: CastPaymentMode::Auto,
                ..
            }
        ));
        board.runner.act(cast).expect("the cast is announced");
        let mut prompts = Vec::new();
        while zone(&board.runner, board.spell) != Zone::Stack
            || !matches!(
                board.runner.state().waiting_for,
                WaitingFor::Priority { .. }
            )
        {
            prompts.push(board.runner.state().waiting_for.variant_name());
            assert!(prompts.len() < 6, "{prompts:?}");
            let answer = match &board.runner.state().waiting_for {
                WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                },
                WaitingFor::PayCost { .. } => GameAction::SelectCards {
                    cards: vec![board.permanents[3]],
                },
                _ => GameAction::PassPriority,
            };
            board.runner.act(answer).expect("the prompt is answered");
        }
        assert_eq!(prompts, expected, "{spell}");
    }
}

/// Mana is counted for each creature and each {T} in the way that adds the most,
/// whatever order the permanents entered in.
#[test]
fn springleaf_drum_taps_a_creature_that_makes_no_mana() {
    let (drum, elves, bears) = ("Springleaf Drum", "Llanowar Elves", "Grizzly Bears");
    assert!(!FuelBoard::new("Open Communications", &["Island", drum, elves]).offered());
    for permanents in [
        ["Island", drum, elves, bears],
        [bears, elves, drum, "Island"],
    ] {
        let mut board = FuelBoard::new("Open Communications", &permanents);
        let id = |name| board.permanents[permanents.iter().position(|&n| n == name).unwrap()];
        let (island, drum, elves, bears) = (id("Island"), id(drum), id(elves), id(bears));
        let spell = board.spell;
        cast_as_offered(&mut board.runner, spell);
        board.activate(drum, 0, &[bears], ManaType::Blue);
        activate_for_mana(&mut board.runner, elves);
        board.finish(&[island], bears);
    }
}

/// Phyrexian Tower makes {C} and leaves the only other creature to Ashnod's Altar.
#[test]
fn phyrexian_tower_leaves_its_creature_to_ashnods_altar() {
    let bears = "Grizzly Bears";
    let one_creature = ["Phyrexian Tower", "Ashnod's Altar", bears, "Plains"];
    assert!(!FuelBoard::new("Federation Resupply", &one_creature).offered());

    let two_creatures = ["Phyrexian Tower", "Ashnod's Altar", bears, bears, "Plains"];
    let mut board = FuelBoard::new("Federation Resupply", &two_creatures);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    // The lands are tapped automatically, the Tower for {C}.
    assert!(board.runner.state().objects[&ids[0]].tapped);
    sacrifice_to(&mut board.runner, ids[1], ids[2]);
    if return_prompt(&board.runner).is_none() {
        confirm_payment(&mut board.runner);
    }
    return_one(&mut board.runner, ids[3], spell);
}

/// Blood Pet, sacrificed for {B}, is a card for Titans' Nest to exile for {C}.
#[test]
fn titans_nest_exiles_a_creature_sacrificed_for_mana() {
    let permanents = ["Island", "Blood Pet", "Titans' Nest", "Grizzly Bears"];
    let mut board = FuelBoard::new("Open Communications", &permanents);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    activate_for_mana(&mut board.runner, ids[1]);
    board.activate(ids[2], 0, &[ids[1]], ManaType::Colorless);
    board.finish(&ids[..1], ids[3]);
}

/// Verdant Mastery may cost {3}{G} and takes no permanent.
#[test]
fn an_alternative_cost_of_only_mana_is_paid_with_springleaf_drum() {
    let mut scenario = main_phase();
    let permanents = [
        "Forest",
        "Springleaf Drum",
        "Forest",
        "Llanowar Elves",
        "Grizzly Bears",
    ];
    let ids = permanents.map(|name| add(&mut scenario, P0, name, Zone::Battlefield));
    let spell = add(&mut scenario, P0, "Verdant Mastery", Zone::Hand);
    let mut runner = scenario.build();
    cast_as_offered(&mut runner, spell);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ) {
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("the alternative cost is chosen");
    }
    activate_for_mana(&mut runner, ids[1]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![ids[4]],
        })
        .expect("the Bears are tapped");
    choose_color(&mut runner, ManaType::Green);
    activate_for_mana(&mut runner, ids[3]);
    for land in [ids[0], ids[2]] {
        tap_if_untapped(&mut runner, land);
    }
    confirm_payment(&mut runner);
    assert_eq!(zone(&runner, spell), Zone::Stack);
}

/// Urza can tap a Springleaf Drum for the mana it would make, so a Drum makes one mana either
/// way (CR 118.3). Where the search can't finish, the cast stays offered.
#[test]
fn a_mana_search_cut_short_hides_no_cast() {
    for drums in [2, 12] {
        let own = [
            vec!["Urza, Lord High Artificer"],
            vec!["Springleaf Drum"; drums],
            vec!["Grizzly Bears"; drums],
        ]
        .concat();
        // {2}{U}, or one mana more than the Drums make.
        let theirs = vec!["Sphere of Resistance"; drums - 2];
        let board = FuelBoard::with("Open Communications", &own, &theirs, &[], &[]);
        assert!(!board.offered(), "{drums} Drums");
    }

    // {16}{U}: all creatures but the one to return are sacrificed, and each choice is another
    // board to try.
    let own = [&["Phyrexian Altar"][..], &DIFFERENT_CREATURES].concat();
    let theirs = ["Sphere of Resistance"; 14];
    assert!(FuelBoard::with("Open Communications", &own, &theirs, &[], &[]).offered());
}

const DIFFERENT_CREATURES: [&str; 18] = [
    "Aegis Turtle",
    "Alaborn Trooper",
    "Balduvian Bears",
    "Bear Cub",
    "Centaur Courser",
    "Coral Merfolk",
    "Craw Wurm",
    "Eager Cadet",
    "Elite Vanguard",
    "Elvish Warrior",
    "Fire Elemental",
    "Fugitive Wizard",
    "Glory Seeker",
    "Goblin Piker",
    "Gray Ogre",
    "Grizzly Bears",
    "Hill Giant",
    "Horned Turtle",
];

impl FuelBoard {
    /// Resolves the spell, which exiles it.
    fn resolve_into_exile(&mut self) {
        resolve_all(&mut self.runner);
        assert_eq!(zone(&self.runner, self.spell), Zone::Exile);
    }
}

/// Transporter Malfunction costs {3}{R}{R}{R}. A Swamp's {B} makes one {R}, whichever of
/// two Blood Celebrants ("{B}, Pay 1 life: Add one mana of any color.") it goes to.
#[test]
fn two_blood_celebrants_share_one_swamp() {
    let board = |lands: [&str; 5]| {
        let permanents = [&["Blood Celebrant", "Blood Celebrant", "Swamp"][..], &lands].concat();
        FuelBoard::new("Transporter Malfunction", &permanents)
    };
    assert!(!board(["Mountain", "Plains", "Plains", "Plains", "Plains"]).offered());

    let mut board = board(["Mountain", "Mountain", "Plains", "Plains", "Plains"]);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    choose_target(&mut board.runner, TargetRef::Player(P1));
    tap_if_untapped(&mut board.runner, ids[2]);
    board.activate(ids[0], 0, &[], ManaType::Red);
    board.finish(&ids[3..], ids[0]);
    board.resolve_into_exile();
    assert_eq!(board.runner.state().players[0].life, 19);
}

/// Treasonous Ogre's {R} pays the {1} of Azorius Signet ("{1}, {T}: Add {W}{U}.").
#[test]
fn treasonous_ogre_starts_azorius_signet() {
    let mut board = FuelBoard::new(
        "Open Communications",
        &["Treasonous Ogre", "Azorius Signet"],
    );
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    for _ in 0..2 {
        board.activate(ids[0], 0, &[], ManaType::Red);
    }
    board.activate(ids[1], 0, &[], ManaType::Blue);
    board.finish(&[], ids[0]);
    board.resolve_into_exile();
    assert_eq!(board.runner.state().players[0].life, 14);
}

/// Federation Resupply costs {3}{W}. Ironworks gives up an artifact for the Signet's {1},
/// then the tapped Signet.
#[test]
fn azorius_signet_makes_the_only_white_mana() {
    let board = |relic: &[&str]| {
        let own = ["Azorius Signet", "Krark-Clan Ironworks", "Grizzly Bears"];
        FuelBoard::new("Federation Resupply", &[&own[..], relic].concat())
    };
    assert!(!board(&[]).offered());

    let mut board = board(&["Darksteel Relic"]);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    sacrifice_to(&mut board.runner, ids[1], ids[3]);
    board.activate(ids[0], 0, &[], ManaType::White);
    sacrifice_to(&mut board.runner, ids[1], ids[0]);
    board.finish(&[], ids[2]);
    board.resolve_into_exile();
}

/// Squandered Resources ("Sacrifice a land: Add one mana of any type the sacrificed land
/// could produce.") makes a second {R} of each tapped Mountain.
#[test]
fn squandered_resources_makes_only_the_lands_colors() {
    let board = |lands: [&str; 3]| {
        let permanents = [&["Squandered Resources", "Grizzly Bears"][..], &lands].concat();
        FuelBoard::new("Transporter Malfunction", &permanents)
    };
    assert!(!board(["Mountain", "Plains", "Plains"]).offered());

    let mut board = board(["Mountain", "Mountain", "Plains"]);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    choose_target(&mut board.runner, TargetRef::Player(P1));
    for land in &ids[2..] {
        tap_if_untapped(&mut board.runner, *land);
        sacrifice_to(&mut board.runner, ids[0], *land);
    }
    board.finish(&[], ids[1]);
    board.resolve_into_exile();
}

/// Skyshroud Elf ("{1}: Add {R} or {W}.") makes each {R} of a Forest's {G}.
#[test]
fn skyshroud_elf_makes_red_mana_of_green() {
    let board = |forests: usize| {
        let permanents = [&["Skyshroud Elf"][..], &vec!["Forest"; forests]].concat();
        FuelBoard::new("Transporter Malfunction", &permanents)
    };
    assert!(!board(4).offered());

    let mut board = board(5);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    choose_target(&mut board.runner, TargetRef::Player(P1));
    let green = |runner: &GameRunner| {
        let mut units = runner.state().players[0].mana_pool.units();
        let unit = units.find(|unit| unit.color == ManaType::Green);
        unit.expect("green mana floats").pip_id
    };
    for forest in &ids[1..4] {
        tap_if_untapped(&mut board.runner, *forest);
        let pip_id = green(&board.runner);
        for action in [
            GameAction::ActivateAbility {
                source_id: ids[0],
                ability_index: 1,
                payment_mode: CastPaymentMode::Manual,
            },
            GameAction::SpendPoolMana { pip_id },
            GameAction::PassPriority,
        ] {
            board.runner.act(action).expect("{G} is spent");
        }
        choose_color(&mut board.runner, ManaType::Red);
    }
    board.activate(ids[0], 0, &[], ManaType::Green);
    board.finish(&ids[4..], ids[0]);
    board.resolve_into_exile();
}

/// What a count of the mana beforehand can't see leaves the cast to the search.
#[test]
fn mana_that_cannot_be_counted_beforehand_is_found() {
    let (open, resupply, energize) = ("Open Communications", "Federation Resupply", "Energize");
    let (malfunction, buffer) = ("Transporter Malfunction", "Pattern Buffer Preservation");
    let (prospector, bears, altar) = ("Skirk Prospector", "Grizzly Bears", "Ashnod's Altar");
    let (ogre, talisman) = ("Treasonous Ogre", "Pristine Talisman");
    #[derive(Default)]
    struct Case {
        what: &'static str,
        spell: &'static str,
        /// The first one is what makes the cast payable.
        own: Vec<&'static str>,
        hand: Vec<&'static str>,
        /// A creature that is summoning sick.
        sick: Vec<usize>,
        life_lost: i32,
    }
    let case = |what, spell, own: &[&'static str]| Case {
        what,
        spell,
        own: own.to_vec(),
        ..Case::default()
    };
    let amount = "an amount that reads the game: {B} for each mana value of the Altar";
    let pili_pala = [
        &["Pili-Pala", "Springleaf Drum", "Mountain"][..],
        &["Forest"; 5],
    ]
    .concat();
    for case in [
        case(
            amount,
            resupply,
            &["Priest of Yawgmoth", altar, "Plains", bears],
        ),
        case(
            "a mana trigger",
            open,
            &["Mirari's Wake", "Island", prospector, bears],
        ),
        case(
            "an ability that another permanent gives",
            open,
            &["Cryptolith Rite", prospector, bears],
        ),
        case(
            "a graveyard that another ability fills",
            open,
            &["Titans' Nest", "Blood Pet", "Island", bears],
        ),
        case(
            "an ability that Cursed Totem forbids until it is sacrificed",
            open,
            &[
                "Krark-Clan Ironworks",
                "Cursed Totem",
                "Birds of Paradise",
                bears,
            ],
        ),
        case(
            "an ability that Margle takes away until it is sacrificed",
            open,
            &[
                "Phyrexian Altar",
                "Margle, Cousin of Yargle",
                "Birds of Paradise",
                "Island",
            ],
        ),
        case("an untap cost", malfunction, &pili_pala),
        case(
            "improvise",
            open,
            &["Inspiring Statuary", "Island", prospector, bears],
        ),
        case(
            "life for a symbol",
            buffer,
            &["K'rrik, Son of Yawgmoth", prospector, bears],
        ),
        case(
            "mana spent as another color",
            malfunction,
            &["Chromatic Orrery", altar, bears, bears],
        ),
        case(
            "delve, for the sacrificed Bears too",
            malfunction,
            &[
                "Teval, Arbiter of Virtue",
                "Phyrexian Altar",
                bears,
                bears,
                bears,
                bears,
            ],
        ),
        Case {
            sick: vec![3],
            ..case(
                "haste once a card is in the graveyard",
                energize,
                &["Anger", altar, "Mountain", "Birds of Paradise"],
            )
        },
        Case {
            life_lost: 18,
            ..case(
                "life that a mana ability gains",
                energize,
                &[talisman, talisman, "Island", ogre],
            )
        },
        Case {
            hand: vec!["Simian Spirit Guide"; 2],
            ..case("a card in hand", open, &["Island", bears])
        },
    ] {
        let offered = |own: &[&str], hand: &[&str], sick: &[usize]| {
            let board = FuelBoard::with(case.spell, own, &["Hill Giant"], hand, &[]);
            let mut board = board.sick(sick);
            board.runner.state_mut().players[0].life -= case.life_lost;
            board.offered()
        };
        assert!(offered(&case.own, &case.hand, &case.sick), "{}", case.what);
        let fewer = match case.hand.as_slice() {
            [] => {
                let shifted: Vec<_> = case.sick.iter().map(|at| at - 1).collect();
                offered(&case.own[1..], &[], &shifted)
            }
            [_, rest @ ..] => offered(&case.own, rest, &case.sick),
        };
        assert!(!fewer, "without {}", case.what);
    }
}

/// The only {W} would come of sacrificing the creature that has to be returned.
#[test]
fn the_owed_creature_makes_no_mana_in_the_search() {
    let board = |bears: usize| {
        let others = ["Phyrexian Altar", "Krark-Clan Ironworks"];
        let permanents = [&others[..], &["Forest"; 4], &vec!["Grizzly Bears"; bears]].concat();
        FuelBoard::new("Federation Resupply", &permanents)
    };
    assert!(!board(1).offered());
    assert!(board(2).offered());
}

/// Springleaf Drum has to tap the Bears without Paradise Mantle ("Equipped creature has
/// '{T}: Add one mana of any color.'").
#[test]
fn creatures_that_differ_by_an_attachment_are_told_apart() {
    for equipped in [1, 2] {
        let permanents = [
            "Springleaf Drum",
            "Grizzly Bears",
            "Grizzly Bears",
            "Island",
            "Paradise Mantle",
        ];
        let mut board = FuelBoard::new("Open Communications", &permanents);
        let (ids, spell) = (board.permanents.clone(), board.spell);
        let state = board.runner.state_mut();
        state.objects.get_mut(&ids[4]).unwrap().attached_to =
            Some(AttachTarget::Object(ids[equipped]));
        (state.objects.get_mut(&ids[equipped]).unwrap().attachments).push(ids[4]);
        state.layers_dirty.mark_full();
        cast_as_offered(&mut board.runner, spell);
        board.activate(ids[0], 0, &[ids[3 - equipped]], ManaType::Blue);
        board.activate(ids[equipped], 0, &[], ManaType::Blue);
        board.finish(&ids[3..4], ids[1]);
    }
}

/// An amount that the caster announces (CR 107.3a, CR 107.1c), and an ability that can be
/// used only once each turn.
#[test]
fn announced_amounts_and_limited_abilities_pay_as_often_as_they_can() {
    let storage = || CounterType::Generic("storage".to_string());
    for (permanents, counter, count) in [
        (
            &["Mage-Ring Network", "Island", "Grizzly Bears"][..],
            storage(),
            2,
        ),
        (&["Dreadship Reef", "Forest", "Grizzly Bears"], storage(), 2),
        (&["Vivi Ornitier"], CounterType::Plus1Plus1, 3),
    ] {
        for (count, is_offered) in [(count - 1, false), (count, true)] {
            let mut board = FuelBoard::new("Open Communications", permanents);
            let (first, state) = (board.permanents[0], board.runner.state_mut());
            let object = state.objects.get_mut(&first).unwrap();
            object
                .counters_mut(Reader::Outside)
                .insert(counter.clone(), count);
            state.layers_dirty.mark_full();
            assert_eq!(board.offered(), is_offered, "{permanents:?} {count}");
        }
    }
}

/// One mana of its color pays a {2/W} symbol (CR 107.4e), so three creatures sacrificed to
/// Phyrexian Altar pay {2/W}{2/W}{2/W}. The spell is made up because no printed cost that also
/// takes a permanent has such symbols; the nearest is Spectral Procession's mana cost.
#[test]
fn a_hybrid_symbol_asks_for_one_mana() {
    for (bears, is_offered) in [(3, false), (4, true)] {
        let mut scenario = main_phase();
        add(&mut scenario, P0, "Phyrexian Altar", Zone::Battlefield);
        add_n(&mut scenario, P0, "Grizzly Bears", bears);
        let hybrid = cost(0, &[ManaCostShard::TwoWhite; 3]);
        let spell = scenario
            .add_spell_to_graveyard(P0, "Hybrid Beam", false)
            .with_keyword(Keyword::BeamMeUp(hybrid))
            .id();
        assert_eq!(offered(&scenario.build(), spell), is_offered, "{bears}");
    }
}

/// Apprentice Wizard ("{U}, {T}: Add {C}{C}{C}.") makes the {3} of Energize's {3}{U} from one
/// Island. The other Island pays the {U}, and Blood Pet pays for Sphere of Resistance.
#[test]
fn mana_that_pays_for_more_mana_is_not_needed_twice() {
    for (wizards, is_offered) in [(0, false), (1, true), (2, true)] {
        let mut scenario = main_phase();
        add_n(&mut scenario, P0, "Apprentice Wizard", wizards);
        for name in ["Grizzly Bears", "Island", "Island", "Blood Pet"] {
            add(&mut scenario, P0, name, Zone::Battlefield);
        }
        for name in ["Hill Giant", "Sphere of Resistance"] {
            add(&mut scenario, P1, name, Zone::Battlefield);
        }
        let spell = add(&mut scenario, P0, "Energize", Zone::Graveyard);
        assert_eq!(offered(&scenario.build(), spell), is_offered, "{wizards}");
    }
}

/// The turn a creature entered is nothing to a payment, so Bears that differ only by it need
/// no more copies of the game than Bears that don't.
#[test]
fn creatures_that_entered_on_different_turns_are_one_choice() {
    let copies = |creatures: [&str; 4], turns: [u32; 4]| {
        let permanents = [&["Phyrexian Altar"][..], &creatures].concat();
        let mut board = FuelBoard::new("Open Communications", &permanents);
        let state = board.runner.state_mut();
        state.turn_number = 9;
        for (id, turn) in board.permanents[1..].iter().zip(turns) {
            let creature = state.objects.get_mut(id).unwrap();
            creature.entered_battlefield_turn = Some(turn);
        }
        perf_counters::reset();
        assert!(board.offered());
        perf_counters::snapshot().state_clone_for_legality
    };
    let alike = copies(["Grizzly Bears"; 4], [5; 4]);
    assert_eq!(copies(["Grizzly Bears"; 4], [2, 3, 4, 5]), alike);
    assert!(
        copies(
            ["Grizzly Bears", "Squire", "Gray Ogre", "Hill Giant"],
            [5; 4]
        ) > alike
    );
}

/// Pili-Pala untaps without end, so nothing proves beforehand that no mana is red. The choices
/// of a creature to return share the copies of one search.
#[test]
fn another_creature_to_return_adds_no_copies_to_a_long_search() {
    let copies = |others: &[&str]| {
        let own = [
            &["Springleaf Drum", "Pili-Pala"][..],
            &["Forest"; 6],
            others,
        ]
        .concat();
        let board = FuelBoard::new("Transporter Malfunction", &own);
        perf_counters::reset();
        assert!(!board.offered(), "{others:?}");
        perf_counters::snapshot().state_clone_for_legality
    };
    let nine = copies(&DIFFERENT_CREATURES[..9]);
    let eighteen = copies(&DIFFERENT_CREATURES);
    assert!(eighteen < nine + nine / 2, "{eighteen} copies after {nine}");
}

/// How many copies of the game it takes to refuse Transporter Malfunction for `own` and
/// `creatures` beside eight lands without {R}, two Signets and Birds of Paradise. A Mountain
/// makes it payable.
fn copies_to_refuse_red_short(own: &[&str], creatures: &[&str]) -> u64 {
    let lands = [&["Island"; 3][..], &["Swamp"; 4], &["Underground Sea"]].concat();
    let rocks = ["Izzet Signet", "Dimir Signet", "Birds of Paradise"];
    let own = [&lands, &rocks[..], own, creatures].concat();
    let payable = [&own[..], &["Mountain"]].concat();
    assert!(FuelBoard::new("Transporter Malfunction", &payable).offered());
    let board = FuelBoard::new("Transporter Malfunction", &own);
    let before = perf_counters::take_cost_snapshot();
    assert!(!board.offered(), "{own:?}");
    (perf_counters::take_cost_snapshot().since(before)).state_copies
}

/// Izzet Signet ("{1}, {T}: Add {U}{R}.") and Birds of Paradise make two {R} between them,
/// which a count of the mana beforehand sees.
#[test]
fn a_signet_counts_once_toward_each_of_its_colors() {
    let copies = copies_to_refuse_red_short(&["Phyrexian Tower"], &DIFFERENT_CREATURES[..5]);
    assert!(copies < 100, "{copies} copies");
}

/// Lightning Greaves keeps the mana from being counted beforehand, and Phyrexian Tower
/// ("{T}, Sacrifice a creature: Add {B}{B}.") makes each creature a choice of its own. Once the
/// search has no copies left, one estimate settles them all.
#[test]
fn another_creature_to_return_adds_no_estimate_after_a_long_search() {
    let own = ["Phyrexian Tower", "Lightning Greaves"];
    let one = copies_to_refuse_red_short(&own, &DIFFERENT_CREATURES[..1]);
    let six = copies_to_refuse_red_short(&own, &DIFFERENT_CREATURES[..6]);
    assert!(six < one + one / 2, "{six} copies after {one}");
}

/// Simic Signet's {G} and {U} pay one symbol each of Lashweed Lurker's emerge cost {5}{G}{U},
/// less {2} for the Bears sacrificed to it. A Plains and Ashnod's Altar pay the {3}.
#[test]
fn one_signet_pays_two_different_colors() {
    let mut scenario = main_phase();
    for name in ["Simic Signet", "Ashnod's Altar"] {
        add(&mut scenario, P0, name, Zone::Battlefield);
    }
    add_n(&mut scenario, P0, "Plains", 2);
    add_n(&mut scenario, P0, "Grizzly Bears", 2);
    let lurker = add(&mut scenario, P0, "Lashweed Lurker", Zone::Hand);
    assert!(offered(&scenario.build(), lurker));
}

/// Each dual land makes {R} by its own ability, then {R} again for Squandered Resources.
#[test]
fn a_dual_land_makes_red_twice_with_squandered_resources() {
    let board = |dual: &str| {
        let own = [
            "Squandered Resources",
            "Grizzly Bears",
            dual,
            dual,
            "Plains",
        ];
        FuelBoard::new("Transporter Malfunction", &own)
    };
    assert!(board("Volcanic Island").offered());

    let mut board = board("Badlands");
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    choose_target(&mut board.runner, TargetRef::Player(P1));
    for land in &ids[2..] {
        sacrifice_to(&mut board.runner, ids[0], *land);
        let prompt = &board.runner.state().waiting_for;
        if matches!(prompt, WaitingFor::ChooseManaColor { .. }) {
            choose_color(&mut board.runner, ManaType::Red);
        }
    }
    board.finish(&[], ids[1]);
    board.resolve_into_exile();
}

/// Transporter Malfunction costs {3}{R}{R}{R}, and Krark-Clan Ironworks ("Sacrifice an
/// artifact: Add {C}{C}.") pays the {3}. Badlands, a Mountain and Blood Celebrant make two {R}
/// at most. Volcanic Island and Rakdos Signet ("{1}, {T}: Add {B}{R}.") make three with it.
#[test]
fn paying_life_for_the_same_mana_uses_no_copies() {
    let board = |mana: [&str; 2]| {
        let others = [
            "Blood Celebrant",
            "Lightning Greaves",
            "Krark-Clan Ironworks",
        ];
        FuelBoard::new("Transporter Malfunction", &[&others[..], &mana].concat())
    };
    assert!(!board(["Badlands", "Mountain"]).offered());

    let mut board = board(["Volcanic Island", "Rakdos Signet"]);
    let (ids, spell) = (board.permanents.clone(), board.spell);
    let [celebrant, greaves, ironworks, island, signet] = ids[..] else {
        unreachable!()
    };
    assert!(board.offered());
    // Paid automatically, the Signet takes the Island's mana.
    announce_paying(&mut board.runner, spell, CastPaymentMode::Manual);
    choose_target(&mut board.runner, TargetRef::Player(P1));
    sacrifice_to(&mut board.runner, ironworks, greaves);
    board.activate(signet, 0, &[], ManaType::Red);
    board.activate(celebrant, 0, &[], ManaType::Red);
    sacrifice_to(&mut board.runner, ironworks, signet);
    let (_, _, actions) = legal_actions_full(board.runner.state());
    let red = |action: &&GameAction| {
        matches!(action, GameAction::TapLandForMana { selection, .. }
            if selection.mana_type == ManaType::Red)
    };
    let tap = (actions[&island].iter().find(red)).expect("the Island makes {R}");
    board.runner.act(tap.clone()).expect("the Island is tapped");
    board.finish(&[], celebrant);
    board.resolve_into_exile();
    assert_eq!(board.runner.state().players[0].life, 19);
}

/// Pattern Buffer Preservation costs {1}{B}, and {1} more for Sphere of Resistance. Blood
/// Celebrant turns a Swamp's {B} into {B} until 5 life are left. With Thraben Doomsayer ("As
/// long as you have 5 or less life, other creatures you control get +2/+2.") Marwyn, the
/// Nurturer ("{T}: Add an amount of {G} equal to Marwyn's power.") then makes {G}{G}{G}.
#[test]
fn paying_life_that_makes_a_creature_larger_pays_for_the_cast() {
    let board = |other: &str| {
        let own = [
            "Blood Celebrant",
            "Marwyn, the Nurturer",
            other,
            "Swamp",
            "Sphere of Resistance",
        ];
        FuelBoard::new("Pattern Buffer Preservation", &own)
    };
    assert!(!board("Grizzly Bears").offered());

    let mut board = board("Thraben Doomsayer");
    let (ids, spell) = (board.permanents.clone(), board.spell);
    cast_as_offered(&mut board.runner, spell);
    tap_if_untapped(&mut board.runner, ids[3]);
    while board.runner.state().players[0].life > 5 {
        board.activate(ids[0], 0, &[], ManaType::Black);
    }
    board.activate(ids[1], 0, &[], ManaType::Green);
    board.finish(&[], ids[2]);
}

/// Quirion Elves ("{T}: Add one mana of the chosen color.") make {U}{U}, then Ashnod's Altar
/// takes them for {C}{C}{C}{C}. The Bears are sacrificed for the emerge cost.
#[test]
fn creatures_that_make_the_chosen_color_pay_for_emerge_before_their_sacrifice() {
    let mut scenario = main_phase();
    for name in ["Ashnod's Altar", "Grizzly Bears"] {
        add(&mut scenario, P0, name, Zone::Battlefield);
    }
    let elves = add_n(&mut scenario, P0, "Quirion Elves", 2);
    let fiend = add(&mut scenario, P0, "Elder Deep-Fiend", Zone::Hand);
    let mut runner = scenario.build();
    for elf in elves {
        let elf = runner.state_mut().objects.get_mut(&elf).unwrap();
        elf.chosen_attributes
            .push(ChosenAttribute::Color(ManaColor::Blue));
    }
    runner.state_mut().layers_dirty.mark_full();
    assert!(offered(&runner, fiend));
}

/// Coral Atoll ("{T}: Add {C}{U}.") pays two of Energize's four mana beside Ashnod's Altar
/// ("Sacrifice a creature: Add {C}{C}."). An Island pays one.
#[test]
fn coral_atoll_counts_its_colorless_mana_and_its_blue() {
    let board = |land: &str| {
        let own = [land, "Ashnod's Altar", "Grizzly Bears", "Grizzly Bears"];
        let mut board = FuelBoard::with("Energize", &own, &["Hill Giant"], &[], &[]);
        let land = board.permanents[0];
        let land = board.runner.state_mut().objects.get_mut(&land);
        land.expect("the land exists").tapped = false;
        board
    };
    assert!(board("Coral Atoll").offered());
    assert!(!board("Island").offered());
}

/// Cascade Bluffs ("{U/R}, {T}: Add {U}{U}, {U}{R}, or {R}{R}.") makes an Island's {U} into
/// {R}{R}, and the Mountain adds the third {R}. Ashnod's Altar pays the generic mana.
#[test]
fn cascade_bluffs_counts_its_best_combination() {
    let board = |land: &str| {
        let own = [
            &["Island", "Cascade Bluffs", "Ashnod's Altar", land][..],
            &["Grizzly Bears"; 3],
        ]
        .concat();
        FuelBoard::new("Transporter Malfunction", &own)
    };
    assert!(board("Mountain").offered());
    assert!(!board("Plains").offered());
}

/// Whether Elder Deep-Fiend, with emerge {5}{U}{U}, is offered beside `own`, and how many
/// copies of the game that takes.
fn emerge_offer(own: &[&str]) -> (bool, u64) {
    let mut scenario = main_phase();
    for name in own {
        add(&mut scenario, P0, name, Zone::Battlefield);
    }
    let fiend = add(&mut scenario, P0, "Elder Deep-Fiend", Zone::Hand);
    let runner = scenario.build();
    perf_counters::reset();
    let is_offered = offered(&runner, fiend);
    (
        is_offered,
        perf_counters::snapshot().state_clone_for_legality,
    )
}

/// Azorius Signet ("{1}, {T}: Add {W}{U}.") makes the only {U}, and Lightning Greaves keeps the
/// mana from being counted beforehand. The creatures to sacrifice share the copies of one search.
#[test]
fn another_creature_to_sacrifice_adds_no_copies_to_a_long_emerge_search() {
    let offer = |land: &str, creatures: usize| {
        let signets = ["Lightning Greaves", "Orzhov Signet", "Azorius Signet"];
        let lands = [land, "Plains", "Plains", "Swamp", "Swamp"];
        emerge_offer(&[&signets[..], &lands, &DIFFERENT_CREATURES[..creatures]].concat())
    };
    assert!(offer("Island", 4).0);
    let ((four_offered, four), (nine_offered, nine)) = (offer("Plains", 4), offer("Plains", 9));
    assert!(!four_offered && !nine_offered);
    assert!(nine < four + four / 2, "{nine} copies after {four}");
}

/// Craw Wurm (mana value 6) leaves {U}{U} to pay, which Phyrexian Altar ("Sacrifice a creature:
/// Add one mana of any color.") makes from two others. Those leave {5}{U}{U}, more than there
/// is, and finding that out takes all the copies.
#[test]
fn the_largest_emerge_reduction_is_searched_first() {
    let board = [
        "Lightning Greaves",
        "Ashnod's Altar",
        "Phyrexian Altar",
        "Ornithopter",
        "Memnite",
        "Phyrexian Walker",
    ];
    assert!(!emerge_offer(&board).0);
    assert!(emerge_offer(&[&board[..], &["Craw Wurm"]].concat()).0);
}

/// Composite Golem (mana value 6, "Sacrifice this creature: Add {W}{U}{B}{R}{G}.") leaves
/// {U}{U}, and an Island makes one. Hill Giant leaves {1}{U}{U}, which the Golem's mana helps pay.
#[test]
fn a_smaller_emerge_reduction_pays_when_the_largest_is_needed_for_mana() {
    assert!(!emerge_offer(&["Composite Golem", "Island"]).0);
    assert!(emerge_offer(&["Composite Golem", "Hill Giant", "Island"]).0);
}

/// Basal Thrull ("{T}, Sacrifice this creature: Add {B}{B}.") leaves {3}{U}{U} to pay, for which
/// three Islands need the {B}{B} of an untapped Thrull beside the sacrificed one.
#[test]
fn only_the_tapped_one_of_two_emerge_sacrifices_with_the_same_name_pays() {
    let offer = |thrulls_tapped: [bool; 2]| {
        let mut scenario = main_phase();
        let thrulls = add_n(&mut scenario, P0, "Basal Thrull", 2);
        add_n(&mut scenario, P0, "Island", 3);
        let fiend = add(&mut scenario, P0, "Elder Deep-Fiend", Zone::Hand);
        let mut runner = scenario.build();
        for (thrull, tapped) in thrulls.iter().zip(thrulls_tapped) {
            let thrull = runner.state_mut().objects.get_mut(thrull);
            thrull.expect("the Thrull is there").tapped = tapped;
        }
        offered(&runner, fiend)
    };
    assert!(offer([false, true]) && offer([true, false]));
    assert!(!offer([true, true]));
}
