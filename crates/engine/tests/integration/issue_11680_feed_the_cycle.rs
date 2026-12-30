//! Regression coverage for issue #11680: Feed the Cycle's additional cost is a
//! Choice between the forage action and a mana payment. The OneOf branch must
//! be judged and paid per branch, and the cast must still reach its
//! creature-or-planeswalker target declaration.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, AdditionalCost, AdditionalCostOrigin, Effect,
    EffectScope, ReplacementDefinition, TapStateChange, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, ConvokeMode, PayCostKind, ShardChoice, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::{ExileCostSourceZone, Zone};

/// Verbatim Oracle text (Scryfall, `{1}{B}` Instant).
const FEED_THE_CYCLE: &str = "As an additional cost to cast this spell, forage or pay {B}. (To forage, exile three cards from your graveyard or sacrifice a Food.)\nDestroy target creature or planeswalker.";

/// Verbatim Oracle text (Scryfall, `{1}{B/G}{B/G}` 2/3 Creature — Squirrel Warlock).
const CORPSEBERRY_CULTIVATOR: &str = "At the beginning of combat on your turn, you may forage. (Exile three cards from your graveyard or sacrifice a Food.)\nWhenever you forage, put a +1/+1 counter on this creature.";

/// Verbatim Oracle text (Scryfall, `{1}{B}{G}` 3/3 Legendary Creature — Squirrel Warlock).
const CAMELLIA: &str = "Menace\nOther Squirrels you control have menace.\nWhenever you sacrifice one or more Foods, create a 1/1 green Squirrel creature token.\n{2}, Forage: Put a +1/+1 counter on each other Squirrel you control. (To forage, exile three cards from your graveyard or sacrifice a Food.)";

/// Verbatim Oracle text (Scryfall, `{1}{W}` Enchantment).
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";

fn mana(kinds: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .flat_map(|(kind, n)| {
            std::iter::repeat_with(move || ManaUnit::new(*kind, ObjectId(0), false, vec![]))
                .take(*n)
        })
        .collect()
}

/// A printed card, loaded with its parsed Oracle text from the card database.
fn real_card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        crate::support::shared_card_db().expect("integration fixture"),
    )
}

fn zone_tap_state_replacement(
    destination: Zone,
    state: TapStateChange,
    description: &str,
) -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::Moved)
        .destination_zone(destination)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::SetTapState {
                target: TargetFilter::SelfRef,
                scope: EffectScope::Single,
                state,
            },
        ))
        .description(description.to_string())
}

enum CompetingReplacement {
    ExileTapState,
    GraveyardToExile,
}

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    victims: Vec<ObjectId>,
    fodder: Vec<ObjectId>,
    food: Option<ObjectId>,
    cultivator: Option<ObjectId>,
}

/// Builds printed `{1}{B}` Instant Feed the Cycle on P0's turn with two
/// possible targets, the requested graveyard fodder, an optional Food
/// (Gingerbrute), an optional Corpseberry Cultivator, and the requested mana.
fn board_with_options(
    graveyard_cards: usize,
    with_food: bool,
    with_cultivator: bool,
    black_mana: usize,
    replacement_pair: Option<CompetingReplacement>,
) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victims = vec![
        scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id(),
    ];
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Feed the Cycle", true, FEED_THE_CYCLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let fodder = (0..graveyard_cards)
        .map(|i| {
            scenario
                .add_creature_to_graveyard(P0, &format!("Swamp {i}"), 1, 1)
                .id()
        })
        .collect();
    let food = with_food.then(|| {
        scenario
            .add_creature(P0, "Gingerbrute", 1, 1)
            .as_artifact()
            .with_subtypes(vec!["Food", "Golem"])
            .id()
    });
    let cultivator = with_cultivator.then(|| {
        scenario
            .add_creature_from_oracle(P0, "Corpseberry Cultivator", 2, 3, CORPSEBERRY_CULTIVATOR)
            .id()
    });
    if let Some(pair) = replacement_pair {
        match pair {
            CompetingReplacement::ExileTapState => {
                for (name, tap_state) in [
                    ("Synthetic Exile Tap", TapStateChange::Tap),
                    ("Synthetic Exile Untap", TapStateChange::Untap),
                ] {
                    scenario
                        .add_creature(P0, name, 0, 1)
                        .as_enchantment()
                        .with_replacement_definition(zone_tap_state_replacement(
                            Zone::Exile,
                            tap_state,
                            "If a card would be exiled, modify that event.",
                        ));
                }
            }
            CompetingReplacement::GraveyardToExile => {
                // Two printed Rest in Peace enchantments create a real CR 616.1
                // competing replacement choice on P0's sacrificed Food.
                for _ in 0..2 {
                    scenario.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
                }
            }
        }
    }
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, black_mana)]));
    Board {
        runner: scenario.build(),
        spell,
        victims,
        fodder,
        food,
        cultivator,
    }
}

fn board(graveyard_cards: usize, with_food: bool, black_mana: usize) -> Board {
    board_with_options(graveyard_cards, with_food, false, black_mana, None)
}

fn plus_one_counters(runner: &GameRunner, object_id: ObjectId) -> u32 {
    runner.state().objects[&object_id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn forage_event_count(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|ev| {
            matches!(
                ev,
                GameEvent::PlayerPerformedAction {
                    player_id: P0,
                    action: PlayerActionKind::Forage,
                    ..
                }
            )
        })
        .count()
}

fn cast(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announcing Feed the Cycle must reach its additional-cost prompt")
        .events
}

fn choose_target(runner: &mut GameRunner, target: ObjectId) -> Vec<GameEvent> {
    let WaitingFor::TargetSelection {
        selection,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the creature-or-planeswalker target declaration, got {:?}",
            runner.state().waiting_for
        );
    };
    let slot = &target_slots[selection.current_slot];
    assert!(
        slot.legal_targets.contains(&TargetRef::Object(target)),
        "the chosen creature must be a legal target, got {:?}",
        slot.legal_targets
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("choosing Feed the Cycle's target must be accepted")
        .events
}

fn drain_stack_with_replacements(runner: &mut GameRunner) {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while draining stack");
            }
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("choose replacement while draining stack");
            }
            other => panic!("unexpected prompt while draining stack: {other:?}"),
        }
    }
    panic!("stack did not drain");
}

fn assert_cast_committed(runner: &GameRunner, spell: ObjectId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the cast must end with P0 holding priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
}

/// CR 601.2b + CR 601.2h: after the target is declared, the printed "forage or
/// pay {B}" Choice offers the forage branch; choosing it offers the two forage
/// modes, and exiling three cards pays the cost and commits the {1}{B} instant.
#[test]
fn target_then_forage_branch_exiles_three_cards() {
    let Board {
        mut runner,
        spell,
        victims,
        fodder,
        food,
        ..
    } = board(3, true, 3);
    assert!(
        runner.state().objects[&spell]
            .card_types
            .core_types
            .contains(&CoreType::Instant),
        "Feed the Cycle must be an instant"
    );
    cast(&mut runner, spell);
    choose_target(&mut runner, victims[0]);

    let WaitingFor::OptionalCostChoice { cost, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the forage-or-pay Choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let AdditionalCost::Choice(branches) = cost else {
        panic!("expected a Choice, got {cost:?}");
    };
    assert_eq!(branches.len(), 2, "forage and pay {{B}}: {branches:?}");
    assert!(
        matches!(branches[0], AbilityCost::OneOf { .. }),
        "branch 0 is forage, got {:?}",
        branches[0]
    );
    assert!(
        matches!(branches[1], AbilityCost::Mana { .. }),
        "branch 1 is pay {{B}}, got {:?}",
        branches[1]
    );

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the forage branch must be selectable");

    let WaitingFor::OptionalCostChoice { cost, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the forage mode Choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let AdditionalCost::Choice(modes) = cost else {
        panic!("expected a Choice of forage modes, got {cost:?}");
    };
    assert_eq!(modes.len(), 2, "exile three or sacrifice a Food: {modes:?}");
    assert!(
        matches!(modes[0], AbilityCost::Exile { .. }),
        "mode 0 is exile three, got {:?}",
        modes[0]
    );
    assert!(
        matches!(modes[1], AbilityCost::Sacrifice(_)),
        "mode 1 is sacrifice a Food, got {:?}",
        modes[1]
    );

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the exile mode must be selectable");

    let WaitingFor::PayCost {
        choices,
        count,
        min_count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the exile-three payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 3, "forage exiles exactly three cards");
    assert_eq!(min_count, 3, "fixed-count exile must require all three");
    assert!(
        fodder.iter().all(|id| choices.contains(id)),
        "the graveyard fodder must be selectable, got {choices:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exiling three cards must pay the forage cost");

    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().objects[&spell].additional_cost_payment_count,
        1,
        "one printed additional cost is recorded once"
    );
    assert!(
        fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "the three fodder cards must be exiled"
    );
    assert_eq!(
        runner.state().objects[&food.expect("food exists")].zone,
        Zone::Battlefield,
        "the Food is untouched when the exile mode is paid"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.slotted_units().count(),
        1,
        "only the printed {{1}}{{B}} is paid; forage pays no mana"
    );
}

/// CR 601.2b + CR 601.2h + CR 118.3: with no cards to exile and no Food, the
/// forage branch is unpayable, so after the target is declared the printed
/// pay-{B} branch is applied without a prompt and spends three mana ({1}{B}+{B}).
/// With only two mana and no forage resources, casting is refused.
#[test]
fn pay_branch_is_applied_when_only_it_is_offerable() {
    // CR 118.3: {1}{B} + {B} requires three mana; two mana cannot cast without forage.
    let Board {
        mut runner,
        spell,
        victims,
        ..
    } = board(0, false, 2);
    let card_id = runner.state().objects[&spell].card_id;
    let cast_result = runner.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    if cast_result.is_ok() {
        let target_result = runner.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victims[1])),
        });
        assert!(
            target_result.is_err() || runner.state().objects[&spell].zone == Zone::Hand,
            "two mana with no forage resources cannot commit {{1}}{{B}} plus {{B}}; zone={:?}, waiting={:?}",
            runner.state().objects[&spell].zone,
            runner.state().waiting_for
        );
    }

    let Board {
        mut runner,
        spell,
        victims,
        ..
    } = board(0, false, 3);
    cast(&mut runner, spell);
    choose_target(&mut runner, victims[1]);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the sole payable branch must not prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().players[0].mana_pool.slotted_units().count(),
        0,
        "the printed {{1}}{{B}} plus the additional {{B}} (3 mana total) are paid"
    );
}

/// CR 601.2b: with {1}{B} (2 mana) and three graveyard cards but no Food, only
/// the forage exile mode is payable and is applied without a second prompt.
#[test]
fn sole_forage_mode_is_applied_without_a_second_prompt() {
    let Board {
        mut runner,
        spell,
        victims,
        fodder,
        ..
    } = board(3, false, 2);
    cast(&mut runner, spell);
    choose_target(&mut runner, victims[0]);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the sole payable branch/mode must not prompt, got {:?}",
        runner.state().waiting_for
    );
    let WaitingFor::PayCost {
        count, min_count, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the exile-three payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 3);
    assert_eq!(min_count, 3);
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exiling three cards must pay the forage cost");

    assert_cast_committed(&runner, spell);
    assert!(
        fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "the three fodder cards must be exiled"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.slotted_units().count(),
        0,
        "only the printed {{1}}{{B}} (2 mana) is paid"
    );
}

/// CR 701.61a + CR 603.2: paying Feed the Cycle's forage cost via either mode
/// triggers Corpseberry Cultivator once; paying {B} triggers it zero times;
/// the spell resolves and destroys its target in all three cases.
#[test]
fn feed_the_cycle_forage_modes_trigger_corpseberry_and_pay_branch_does_not() {
    // (1) Forage via exile-three: 1 Cultivator trigger, target destroyed, 2 mana spent.
    {
        let Board {
            mut runner,
            spell,
            victims,
            fodder,
            food,
            cultivator,
        } = board_with_options(3, true, true, 3, None);
        let cultivator = cultivator.expect("cultivator");
        let food = food.expect("food");
        let mut events = Vec::new();
        events.extend(cast(&mut runner, spell));
        events.extend(choose_target(&mut runner, victims[0]));
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost { index: 0 })
                .expect("choose forage branch")
                .events,
        );
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost { index: 0 })
                .expect("choose exile-three forage mode")
                .events,
        );
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: fodder.clone(),
                })
                .expect("exile three cards to forage")
                .events,
        );
        assert_cast_committed(&runner, spell);
        assert_eq!(forage_event_count(&events), 1);
        runner.advance_until_stack_empty();
        assert_eq!(
            plus_one_counters(&runner, cultivator),
            1,
            "exile-three forage must trigger Corpseberry Cultivator once"
        );
        assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&food].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().players[0].mana_pool.slotted_units().count(),
            1
        );
    }

    // (2) Forage via sacrifice-Food: 1 Cultivator trigger, target destroyed, 2 mana spent.
    {
        let Board {
            mut runner,
            spell,
            victims,
            fodder,
            food,
            cultivator,
        } = board_with_options(3, true, true, 3, None);
        let cultivator = cultivator.expect("cultivator");
        let food = food.expect("food");
        let mut events = Vec::new();
        events.extend(cast(&mut runner, spell));
        events.extend(choose_target(&mut runner, victims[0]));
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost { index: 0 })
                .expect("choose forage branch")
                .events,
        );
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost { index: 1 })
                .expect("choose sacrifice-Food forage mode")
                .events,
        );
        events.extend(
            runner
                .act(GameAction::SelectCards { cards: vec![food] })
                .expect("sacrifice Food to forage")
                .events,
        );
        assert_cast_committed(&runner, spell);
        // CR 608.2k: the Food is bound by the printed declaration.
        assert_eq!(
            runner.state().objects[&spell]
                .cast_cost_paid_object
                .as_ref()
                .map(|paid| (paid.object_id, paid.cost_origin)),
            Some((food, AdditionalCostOrigin::Printed))
        );
        assert_eq!(forage_event_count(&events), 1);
        runner.advance_until_stack_empty();
        assert_eq!(
            plus_one_counters(&runner, cultivator),
            1,
            "sacrifice-Food forage must trigger Corpseberry Cultivator once"
        );
        assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&food].zone, Zone::Graveyard);
        assert!(fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
        assert_eq!(
            runner.state().players[0].mana_pool.slotted_units().count(),
            1
        );
    }

    // (3) Pay {B} branch: 0 Cultivator triggers, target destroyed, 3 mana spent.
    {
        let Board {
            mut runner,
            spell,
            victims,
            fodder,
            food,
            cultivator,
        } = board_with_options(3, true, true, 3, None);
        let cultivator = cultivator.expect("cultivator");
        let food = food.expect("food");
        let mut events = Vec::new();
        events.extend(cast(&mut runner, spell));
        events.extend(choose_target(&mut runner, victims[0]));
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost { index: 1 })
                .expect("choose pay {B} branch")
                .events,
        );
        assert_cast_committed(&runner, spell);
        assert_eq!(forage_event_count(&events), 0);
        runner.advance_until_stack_empty();
        assert_eq!(
            plus_one_counters(&runner, cultivator),
            0,
            "paying {{B}} must not trigger Corpseberry Cultivator"
        );
        assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&food].zone, Zone::Battlefield);
        assert!(fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
        assert_eq!(
            runner.state().players[0].mana_pool.slotted_units().count(),
            0
        );
    }
}

/// CR 701.61a + CR 118.11 + CR 616.1: when competing replacements pause either
/// forage mode (exile-three or Food sacrifice), no Forage event is published
/// until replacement choices finish, and surviving a serialized round-trip
/// still publishes exactly one Forage event and triggers Corpseberry Cultivator.
#[test]
fn feed_the_cycle_forage_publishes_after_replacement_choices() {
    // (1) Exile-three mode paused by competing replacements on Zone::Exile
    // (CR 118.11 + CR 616.1). Synthetic-card note: no printed card replaces a
    // graveyard-to-exile zone change (nearest printed zone-change replacement:
    // Rest in Peace); this synthetic pair exercises the shared
    // `PendingCostMoveResume::Cast` pause/resume and serialization path.
    {
        let Board {
            mut runner,
            spell,
            victims,
            fodder,
            cultivator,
            ..
        } = board_with_options(3, false, true, 2, Some(CompetingReplacement::ExileTapState));
        let cultivator = cultivator.expect("cultivator");
        let mut events = Vec::new();
        events.extend(cast(&mut runner, spell));
        events.extend(choose_target(&mut runner, victims[0]));
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: fodder.clone(),
                })
                .expect("submit exile-three under competing replacements")
                .events,
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            forage_event_count(&events),
            0,
            "forage must not publish before exile replacements settle"
        );
        let serialized = serde_json::to_string(runner.state()).expect("serialize paused exile");
        *runner.state_mut() = serde_json::from_str(&serialized).expect("deserialize paused exile");

        let mut replacement_choices = 0;
        while matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("order exile replacement")
                    .events,
            );
            replacement_choices += 1;
            // CR 118.11: Forage is published only once the last of the three
            // exiles settles, never on an answer that leaves another open.
            if matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ) {
                assert_eq!(
                    forage_event_count(&events),
                    0,
                    "answer {replacement_choices} left a replacement prompt open, so \
                     forage must not have published yet"
                );
            }
        }
        assert_eq!(replacement_choices, 3);
        assert_cast_committed(&runner, spell);
        assert_eq!(forage_event_count(&events), 1);
        runner.advance_until_stack_empty();
        assert_eq!(plus_one_counters(&runner, cultivator), 1);
        assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Graveyard);
    }

    // (2) Sacrifice-Food mode paused by competing graveyard->exile redirects (CR 118.11).
    {
        let Board {
            mut runner,
            spell,
            victims,
            food,
            cultivator,
            ..
        } = board_with_options(
            0,
            true,
            true,
            2,
            Some(CompetingReplacement::GraveyardToExile),
        );
        let cultivator = cultivator.expect("cultivator");
        let food = food.expect("food");
        let mut events = Vec::new();
        events.extend(cast(&mut runner, spell));
        events.extend(choose_target(&mut runner, victims[0]));
        events.extend(
            runner
                .act(GameAction::SelectCards { cards: vec![food] })
                .expect("submit Food sacrifice under competing redirects")
                .events,
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            forage_event_count(&events),
            0,
            "forage must not publish before Food sacrifice replacement settles"
        );
        let serialized = serde_json::to_string(runner.state()).expect("serialize paused sacrifice");
        *runner.state_mut() =
            serde_json::from_str(&serialized).expect("deserialize paused sacrifice");

        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("order Food redirect replacement")
                .events,
        );
        assert_cast_committed(&runner, spell);
        assert_eq!(runner.state().objects[&food].zone, Zone::Exile);
        assert_eq!(forage_event_count(&events), 1);
        drain_stack_with_replacements(&mut runner);
        assert_eq!(plus_one_counters(&runner, cultivator), 1);
        assert_eq!(runner.state().objects[&victims[0]].zone, Zone::Exile);
    }
}

/// CR 601.2h: with eleven Swamps in graveyard, no Food, and {1}{B} available,
/// forage exile is the only payable branch. Its prompt advertises `min_count == 3`
/// so `legal_actions` offers three-card `SelectCards` actions instead of exhausting
/// the candidate cap on illegal 0-, 1-, and 2-card subsets.
#[test]
fn eleven_graveyard_cards_offers_three_card_legal_action_and_commits() {
    let Board {
        mut runner,
        spell,
        victims,
        ..
    } = board(11, false, 2);
    cast(&mut runner, spell);
    choose_target(&mut runner, victims[0]);

    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count,
        min_count,
        choices,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected graveyard exile PayCost prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 3);
    assert_eq!(min_count, 3);
    assert_eq!(choices.len(), 11);

    let actions = engine::ai_support::legal_actions(runner.state());
    let select_actions: Vec<&GameAction> = actions
        .iter()
        .filter(|action| matches!(action, GameAction::SelectCards { .. }))
        .collect();
    assert!(
        !select_actions.is_empty(),
        "legal_actions must offer valid 3-card exile selections with 11 graveyard cards"
    );
    assert!(
        select_actions.iter().all(|action| matches!(
            action,
            GameAction::SelectCards { cards } if cards.len() == 3
        )),
        "every offered SelectCards action must select exactly 3 cards: {select_actions:?}"
    );

    let chosen_action = select_actions[0].clone();
    runner
        .act(chosen_action)
        .expect("submitting a legal 3-card selection must commit Feed the Cycle");
    assert_cast_committed(&runner, spell);
    assert_eq!(runner.state().players[0].graveyard.len(), 8);
    assert_eq!(runner.state().exile.len(), 3);
    assert_eq!(
        runner.state().players[0].mana_pool.slotted_units().count(),
        0
    );
}

/// Sibling path (CR 701.61a + CR 602.2b + CR 601.2h): Camellia, the Seedmiser's
/// `{2}, Forage:` activation shares both fixes — both forage modes trigger
/// Corpseberry Cultivator, and an eleven-card graveyard offers 3-card legal actions.
#[test]
fn camellia_forage_activation_triggers_corpseberry_and_eleven_card_legal_actions() {
    for choose_exile in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let camellia = scenario
            .add_creature(P0, "Camellia, the Seedmiser", 3, 3)
            .with_subtypes(vec!["Squirrel", "Warlock"])
            .from_oracle_text(CAMELLIA)
            .id();
        let cultivator = scenario
            .add_creature_from_oracle(P0, "Corpseberry Cultivator", 2, 3, CORPSEBERRY_CULTIVATOR)
            .with_subtypes(vec!["Squirrel", "Warlock"])
            .id();
        let food = scenario
            .add_creature(P0, "Gingerbrute", 1, 1)
            .as_artifact()
            .with_subtypes(vec!["Food", "Golem"])
            .id();
        let gy_count = if choose_exile { 11 } else { 3 };
        let names: Vec<String> = (0..gy_count).map(|i| format!("Swamp {i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        scenario.with_graveyard(P0, &refs);
        scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 2)]));
        let mut runner = scenario.build();

        let mut events = Vec::new();
        let act_res = runner
            .act(GameAction::ActivateAbility {
                source_id: camellia,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Camellia activation succeeds");
        events.extend(act_res.events);
        let WaitingFor::ActivationCostOneOfChoice { costs, .. } = act_res.waiting_for else {
            panic!("expected ActivationCostOneOfChoice");
        };
        let branch_idx = costs
            .iter()
            .position(|c| {
                if choose_exile {
                    matches!(c, AbilityCost::Exile { .. })
                } else {
                    matches!(c, AbilityCost::Sacrifice(_))
                }
            })
            .expect("expected forage branch");
        events.extend(
            runner
                .act(GameAction::ChooseActivationCostBranch { index: branch_idx })
                .expect("choose Camellia forage branch")
                .events,
        );

        if choose_exile {
            let actions = engine::ai_support::legal_actions(runner.state());
            let three_card = actions
                .into_iter()
                .find(|a| matches!(a, GameAction::SelectCards { cards } if cards.len() == 3))
                .expect("Camellia exile forage with 11 graveyard cards must offer 3-card action");
            events.extend(
                runner
                    .act(three_card)
                    .expect("submit 3-card Camellia exile")
                    .events,
            );
        } else {
            events.extend(
                runner
                    .act(GameAction::SelectCards { cards: vec![food] })
                    .expect("submit Food sacrifice for Camellia")
                    .events,
            );
        }

        assert_eq!(forage_event_count(&events), 1);
        if let WaitingFor::OrderTriggers { triggers, .. } = runner.state().waiting_for.clone() {
            // CR 603.3b: Food sacrifice triggers both Camellia's Food trigger and
            // Corpseberry's forage trigger simultaneously.
            let order: Vec<usize> = (0..triggers.len()).collect();
            runner
                .act(GameAction::OrderTriggers { order })
                .expect("order simultaneous Camellia and Corpseberry triggers");
        }
        assert!(
            runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.source_id == cultivator),
            "choose_exile={choose_exile}: Corpseberry's forage trigger must be on the stack"
        );
        runner.advance_until_stack_empty();
        // Corpseberry Cultivator is a Squirrel too, so it gets +1/+1 from its own
        // forage trigger AND +1/+1 from Camellia's ability (total 2 counters).
        assert_eq!(
            plus_one_counters(&runner, cultivator),
            2,
            "choose_exile={choose_exile}: Corpseberry gets 1 counter from foraging + 1 from Camellia"
        );
    }
}

/// Verbatim Oracle text (Scryfall, Land).
const CRYPT_OF_AGADEEM: &str = "This land enters tapped.\n{T}: Add {B}.\n{2}, {T}: Add {B} for each black creature card in your graveyard.";

/// Verbatim Oracle text (Scryfall, `{1}{B}{B}` Sorcery).
const NECROTIC_FUMES: &str = "As an additional cost to cast this spell, exile a creature you control.\nExile target creature or planeswalker.";

/// Verbatim Oracle text (Scryfall, `{G}` 1/1 Creature — Elf Druid).
const LLANOWAR_ELVES: &str = "{T}: Add {G}.";

fn manual_cast(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announcing the spell must reach its target declaration")
        .events
}

fn assert_in_mana_payment(runner: &GameRunner, context: &str) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{context}: the cast must be in its mana-ability window, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 601.2g + CR 601.2h + CR 701.61a: the forage exile is a cost, and mana
/// abilities are activated before costs are paid. P0 has {B}{B} floating, an
/// untapped Crypt of Agadeem and three black creature cards (Diregraf Ghouls)
/// in the graveyard. After choosing forage, the cast
/// is in its mana-ability window with the Ghouls still in the graveyard, so
/// Crypt's counted ability spends the {B}{B} for {B}{B}{B}. The commit then
/// pays {1}{B}, exiles the Ghouls, publishes one Forage, and leaves {B}.
#[test]
fn forage_exile_waits_for_crypt_of_agadeem_in_the_mana_window() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    // A second legal target keeps the target declaration interactive.
    scenario.add_creature(P1, "Runeclaw Bear", 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Feed the Cycle", true, FEED_THE_CYCLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let crypt = scenario
        .add_land_from_oracle(P0, "Crypt of Agadeem", CRYPT_OF_AGADEEM)
        .id();
    let ghouls: Vec<ObjectId> = (0..3)
        .map(|_| {
            scenario
                .add_creature_to_graveyard(P0, "Diregraf Ghoul", 2, 2)
                .with_mana_cost(ManaCost::Cost {
                    generic: 0,
                    shards: vec![ManaCostShard::Black],
                })
                .with_color(vec![ManaColor::Black])
                .id()
        })
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
    let mut runner = scenario.build();

    let mut events = manual_cast(&mut runner, spell);
    events.extend(choose_target(&mut runner, bears));
    // CR 601.2b: Crypt's {T}: Add {B} makes the pay-{B} branch payable too, so
    // the printed Choice is offered; choose forage. With no Food its exile mode
    // is the only one and is applied without a second prompt.
    events.extend(
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("the forage branch must be selectable")
            .events,
    );
    assert_in_mana_payment(&runner, "before choosing exile cards");
    assert!(
        ghouls
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Graveyard),
        "CR 601.2g: the Ghouls stay in the graveyard until the costs are paid"
    );
    assert_eq!(
        forage_event_count(&events),
        0,
        "CR 701.61a: nothing has been foraged before the exile is paid"
    );

    let (_, _, grouped) = legal_actions_full(runner.state());
    let counted = grouped
        .values()
        .flatten()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.source.object_id == crypt && selection.ability_index == Some(1))
        })
        .cloned()
        .expect("Crypt's counted mana ability is offered in the mana-ability window");
    runner
        .act(counted)
        .expect("Crypt's counted ability can be activated during the cast");
    let mut guard = 0;
    while !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        guard += 1;
        assert!(guard < 8, "stuck at {:?}", runner.state().waiting_for);
        let next = legal_actions(runner.state())
            .into_iter()
            .next()
            .expect("a prompt has an answer");
        runner.act(next).expect("answer Crypt's payment prompt");
    }
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        3,
        "Crypt spends {{B}}{{B}} and adds {{B}} for each of the three Ghouls"
    );
    assert!(runner.state().objects[&crypt].tapped);

    events.extend(
        runner
            .act(GameAction::PassPriority)
            .expect("pay {1}{B}")
            .events,
    );
    assert_eq!(forage_event_count(&events), 0);
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count: 3,
        min_count: 3,
        ref choices,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected the forage exile prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, &ghouls);
    let commit = runner
        .act(GameAction::SelectCards {
            cards: ghouls.clone(),
        })
        .expect("exile the Ghouls");
    events.extend(commit.events.iter().cloned());

    assert_cast_committed(&runner, spell);
    assert!(
        ghouls
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "CR 601.2h: the commit exiles the three Ghouls"
    );
    assert_eq!(
        forage_event_count(&commit.events),
        1,
        "CR 701.61a: the commit that exiles the Ghouls forages once"
    );
    assert_eq!(forage_event_count(&events), 1);
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "{{1}}{{B}} is paid from the three black mana, leaving {{B}}"
    );
}

/// CR 601.2g + CR 601.2h: the same holds for a battlefield exile cost. Necrotic
/// Fumes exiles a creature P0 controls; the chosen Llanowar Elves stays on the
/// battlefield through the mana-ability window, taps for {G} toward the {1},
/// and is exiled at the commit. Exiling it at selection would leave the {1}
/// unpayable.
#[test]
fn battlefield_exile_cost_waits_for_its_own_mana_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Necrotic Fumes", false, NECROTIC_FUMES)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        })
        .id();
    let elves = scenario
        .add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, LLANOWAR_ELVES)
        .id();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
    let mut runner = scenario.build();

    manual_cast(&mut runner, spell);
    choose_target(&mut runner, bears);
    assert_in_mana_payment(&runner, "before choosing exile cards");
    assert_eq!(
        runner.state().objects[&elves].zone,
        Zone::Battlefield,
        "CR 601.2g: the Elves stay on the battlefield until the costs are paid"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: elves,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Elves can still tap for mana");
    runner
        .act(GameAction::PassPriority)
        .expect("the commit pays {1}{B}{B} and exiles the Elves");
    let WaitingFor::PayCost {
        kind: PayCostKind::ExilePermanent { .. },
        ref choices,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected the exile-a-creature prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, &[elves]);
    runner
        .act(GameAction::SelectCards { cards: vec![elves] })
        .expect("choosing the Elves must be accepted");

    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().objects[&elves].zone,
        Zone::Exile,
        "CR 601.2h: the commit exiles the Elves"
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

/// Verbatim Oracle text (Scryfall, `{2}{R}` 1/4 Creature — Dwarf Sorcerer).
const RUBBLE_ROUSER: &str = "When this creature enters, you may discard a card. If you do, draw a card.\n{T}, Exile a card from your graveyard: Add {R}. When you do, this creature deals 1 damage to each opponent.";

/// CR 118.3 + CR 601.2g: Rubble Rouser can use any of four cards before
/// the caster chooses three for forage. Its card cannot pay both costs.
#[test]
fn forage_cannot_reuse_the_card_exiled_for_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_creature(P1, "Runeclaw Bear", 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Feed the Cycle", true, FEED_THE_CYCLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let rouser = scenario
        .add_creature_from_oracle(P0, "Rubble Rouser", 1, 4, RUBBLE_ROUSER)
        .id();
    let graveyard: Vec<ObjectId> = (0..4)
        .map(|i| {
            scenario
                .add_creature_to_graveyard(P0, &format!("Swamp {i}"), 1, 1)
                .id()
        })
        .collect();
    let (fodder, spare) = (graveyard[..3].to_vec(), graveyard[3]);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 1)]));
    let mut runner = scenario.build();

    let mut events = manual_cast(&mut runner, spell);
    events.extend(choose_target(&mut runner, bears));
    // Forage is the only payable branch: the floating {B} pays the black pip and
    // Rubble Rouser's {R} can pay the generic pip, leaving nothing for pay-{B}.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ) {
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost { index: 0 })
                .expect("the forage branch must be selectable")
                .events,
        );
    }
    assert_in_mana_payment(&runner, "before choosing exile cards");

    events.extend(
        runner
            .act(GameAction::ActivateAbility {
                source_id: rouser,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Rubble Rouser's mana ability can be activated during the cast")
            .events,
    );
    let mut offered_spare = false;
    let mut guard = 0;
    while !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        guard += 1;
        assert!(guard < 8, "stuck at {:?}", runner.state().waiting_for);
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::PayCost {
                choices, count: 1, ..
            } => {
                assert_eq!(choices, graveyard);
                offered_spare = true;
                GameAction::SelectCards { cards: vec![spare] }
            }
            other => legal_actions(runner.state())
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("a prompt has an answer: {other:?}")),
        };
        events.extend(
            runner
                .act(action)
                .expect("answer Rubble Rouser's prompt")
                .events,
        );
    }
    assert!(offered_spare, "Rubble Rouser's exile cost must be prompted");
    assert_eq!(runner.state().objects[&spare].zone, Zone::Exile);
    assert!(
        fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Graveyard),
        "CR 601.2g: the remaining cards stay in the graveyard until the commit"
    );
    assert_eq!(forage_event_count(&events), 0);

    events.extend(
        runner
            .act(GameAction::PassPriority)
            .expect("pay {1}{B}")
            .events,
    );
    assert_eq!(forage_event_count(&events), 0);
    let WaitingFor::PayCost { ref choices, .. } = runner.state().waiting_for else {
        panic!("expected forage")
    };
    assert_eq!(choices, &fodder);
    assert!(runner
        .act(GameAction::SelectCards {
            cards: vec![spare, fodder[0], fodder[1]]
        })
        .is_err());
    let commit = runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exile the three remaining cards");
    assert_cast_committed(&runner, spell);
    assert!(fodder
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Exile));
    assert_eq!(forage_event_count(&commit.events), 1);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

/// Verbatim Oracle text (Scryfall, `{3}{U}{U}` Instant).
const FORCE_OF_WILL: &str = "You may pay 1 life and exile a blue card from your hand rather than pay this spell's mana cost.\nCounter target spell.";

/// Verbatim Oracle text (Scryfall, `{3}` Artifact).
const TRINISPHERE: &str = "As long as this artifact is untapped, each spell that would cost less than three mana to cast costs three mana to cast. (Additional mana in the cost may be paid with any color of mana or colorless mana. For example, a spell that would cost {1}{B} to cast costs {2}{B} to cast instead.)";

/// Verbatim Oracle text (Scryfall, `{R}` Instant).
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

/// Verbatim Oracle text (Scryfall, `{U}{U}` Instant).
const COUNTERSPELL: &str = "Counter target spell.";

/// Verbatim Oracle text (Scryfall, `{1}{R}` Enchantment).
const UNDERWORLD_BREACH: &str = "Each nonland card in your graveyard has escape. The escape cost is equal to the card's mana cost plus exile three other cards from your graveyard. (You may cast cards from your graveyard for their escape cost.)\nAt the beginning of the end step, sacrifice this enchantment.";

/// Verbatim Oracle text (Scryfall, `{G}` Instant with Convoke).
const GATHER_COURAGE_BODY: &str = "Target creature gets +2/+2 until end of turn.";

fn find_json_paths_with_object_id(
    value: &serde_json::Value,
    target: ObjectId,
    path: &str,
    out: &mut Vec<String>,
) {
    match value {
        serde_json::Value::Number(num) if num.as_u64() == Some(target.0) => {
            out.push(path.to_string());
        }
        serde_json::Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                find_json_paths_with_object_id(item, target, &format!("{path}[{idx}]"), out);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                find_json_paths_with_object_id(item, target, &format!("{path}.{key}"), out);
            }
        }
        _ => {}
    }
}

fn json_contains_object_id(value: &serde_json::Value, target: ObjectId) -> bool {
    let mut paths = Vec::new();
    find_json_paths_with_object_id(value, target, "$", &mut paths);
    !paths.is_empty()
}

struct ForceOfWillBoard {
    runner: GameRunner,
    force: ObjectId,
    bolt: ObjectId,
    counterspell: ObjectId,
    islands: Vec<ObjectId>,
}

/// Builds a two-player stack where P1 has cast Lightning Bolt targeting P0 and
/// passed priority to P0. P0 holds Force of Will and Counterspell in hand,
/// controls the requested number of untapped Islands, and optionally faces an
/// untapped Trinisphere.
fn force_of_will_board(
    with_trinisphere: bool,
    island_count: usize,
    with_exile_replacements: bool,
) -> ForceOfWillBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if with_trinisphere {
        scenario
            .add_artifact_from_oracle(P1, "Trinisphere", TRINISPHERE)
            .with_mana_cost(ManaCost::Cost {
                generic: 3,
                shards: vec![],
            });
    }
    if with_exile_replacements {
        // No printed pair produces two competing CR 616.1 replacement effects
        // on a Hand -> Exile cost move (nearest printed competing replacement
        // pair: two Rest in Peace enchantments on a Battlefield -> Graveyard
        // cost move, exercised in `feed_the_cycle_forage_publishes_after_replacement_choices`).
        for (name, tap_state) in [
            ("Synthetic Exile Tap", TapStateChange::Tap),
            ("Synthetic Exile Untap", TapStateChange::Untap),
        ] {
            scenario
                .add_creature(P0, name, 0, 1)
                .as_enchantment()
                .with_replacement_definition(zone_tap_state_replacement(
                    Zone::Exile,
                    tap_state,
                    "If a card would be exiled, modify that event.",
                ));
        }
    }
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Red],
        })
        .with_color(vec![ManaColor::Red])
        .id();
    let force = scenario
        .add_spell_to_hand_from_oracle(P0, "Force of Will", true, FORCE_OF_WILL)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .with_color(vec![ManaColor::Blue])
        .id();
    let counterspell = scenario
        .add_spell_to_hand_from_oracle(P0, "Counterspell", true, COUNTERSPELL)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .with_color(vec![ManaColor::Blue])
        .id();
    // A second hidden card in P0's hand guarantees Counterspell's hand slot is
    // not trivially the sole card in hand.
    scenario.add_land_to_hand(P0, "Island");
    let islands: Vec<ObjectId> = (0..island_count)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    scenario.with_mana_pool(
        P1,
        mana(&[(ManaType::Red, if with_trinisphere { 3 } else { 1 })]),
    );
    let mut runner = scenario.build();

    // Pass priority from P0 to P1 so P1 can cast Lightning Bolt.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    let bolt_card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id: bolt_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Lightning Bolt");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P1 targets P0 with Lightning Bolt");
    // P1 holds priority after casting Lightning Bolt; pass it to P0.
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority to P0");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "P0 must hold priority with Lightning Bolt on the stack"
    );

    ForceOfWillBoard {
        runner,
        force,
        bolt,
        counterspell,
        islands,
    }
}

/// Announce the pitch alternative and stop at mana, or pay immediately at zero.
fn start_manual_force_pitch(
    runner: &mut GameRunner,
    force: ObjectId,
    bolt: ObjectId,
    counterspell: ObjectId,
) -> (WaitingFor, Vec<GameEvent>) {
    let force_card_id = runner.state().objects[&force].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: force,
            card_id: force_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announcing manual Force of Will must succeed");

    // A taxed spell stops at mana. A free spell goes straight to the pitch.
    let mut events = Vec::new();
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                events.extend(
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(bolt)),
                        })
                        .expect("Force of Will must target Lightning Bolt")
                        .events,
                );
            }
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Choice(branches),
                ..
            } => {
                let alt_idx = branches
                    .iter()
                    .position(|branch| !matches!(branch, AbilityCost::Mana { .. }))
                    .expect("Force of Will must offer its pitch alternative cost");
                events.extend(
                    runner
                        .act(GameAction::DecideOptionalCost { index: alt_idx })
                        .expect("choosing Force of Will's pitch alternative cost must succeed")
                        .events,
                );
            }
            WaitingFor::ManaPayment { .. } => return (runner.state().waiting_for.clone(), events),
            WaitingFor::PayCost {
                kind:
                    PayCostKind::ExileFromZone {
                        zone: ExileCostSourceZone::Hand,
                    },
                choices,
                ..
            } => {
                assert_eq!(choices, [counterspell]);
                events.extend(
                    runner
                        .act(GameAction::SelectCards {
                            cards: vec![counterspell],
                        })
                        .expect("selecting Counterspell from hand must succeed")
                        .events,
                );
                return (runner.state().waiting_for.clone(), events);
            }
            other => panic!("unexpected prompt during manual Force of Will pitch: {other:?}"),
        }
    }
    panic!("manual Force of Will did not reach payment")
}

/// CR 400.2 + CR 601.2g + CR 601.2h: While a pitched hand card waits for a
/// queued exile payment (Force of Will under Trinisphere), the card is still
/// in hand (a hidden zone). Neither its ID nor its identity may appear in an
/// opponent's (or spectator's) serialized projection, including if the caster
/// cancels; completing the cast exiles it publicly.
#[test]
fn pitched_hand_card_stays_hidden_from_opponent_until_commit_and_on_cancel() {
    // (1) Pause at Trinisphere's {3} ManaPayment, inspect opponent + spectator
    // projections, then cancel the cast and re-verify.
    {
        let ForceOfWillBoard {
            mut runner,
            force,
            bolt,
            counterspell,
            ..
        } = force_of_will_board(true, 3, false);

        let (waiting, _) = start_manual_force_pitch(&mut runner, force, bolt, counterspell);
        assert!(
            matches!(waiting, WaitingFor::ManaPayment { player: P0, .. }),
            "Trinisphere's {{3}} floor must open ManaPayment for manual Force of Will, got {waiting:?}"
        );
        assert_eq!(
            runner.state().objects[&counterspell].zone,
            Zone::Hand,
            "CR 601.2g: pitched Counterspell remains in hand until the commit"
        );

        for (label, projected) in [
            ("opponent", filter_state_for_viewer(runner.state(), P1)),
            (
                "spectator",
                filter_state_for_unseated_viewer(runner.state()),
            ),
        ] {
            let full_json = serde_json::to_string(&projected).expect("serialize projection");
            assert!(
                !full_json.contains("Counterspell"),
                "CR 400.2 ({label}): pitched card identity leaked while still in hand: {full_json}"
            );
            let pending_json = serde_json::to_value(&projected.pending_cast)
                .expect("serialize projected pending_cast");
            assert!(
                !json_contains_object_id(&pending_json, counterspell),
                "CR 400.2 ({label}): pitched card ID leaked in pending_cast: {pending_json}"
            );
            let waiting_json = serde_json::to_value(&projected.waiting_for)
                .expect("serialize projected waiting_for");
            assert!(
                !json_contains_object_id(&waiting_json, counterspell),
                "CR 400.2 ({label}): pitched card ID leaked in waiting_for: {waiting_json}"
            );
            let stack_json =
                serde_json::to_value(&projected.stack).expect("serialize projected stack");
            assert!(
                !json_contains_object_id(&stack_json, counterspell),
                "CR 400.2 ({label}): pitched card ID leaked on stack: {stack_json}"
            );
            if let Some(pending) = projected.pending_cast.as_deref() {
                assert!(
                    pending.ability.cost_paid_object.is_none()
                        && pending.ability.cost_paid_objects.is_empty(),
                    "CR 400.2 ({label}): deferred exile must not stamp cost_paid snapshots before commit"
                );
            }
            // Exhaustive whole-state check: Counterspell's ObjectId must not
            // appear anywhere in the projected state outside P0's redacted hand
            // slot.
            let mut stripped = serde_json::to_value(&projected).expect("projected value");
            if let Some(root) = stripped.as_object_mut() {
                // Exclude non-object-ID scalar counters / format constants that can
                // coincidentally equal a small numeric ObjectId (e.g. 4).
                root.remove("format_config");
                root.remove("next_pip_id");
            }
            if let Some(players) = stripped.get_mut("players").and_then(|v| v.as_array_mut()) {
                for p in players {
                    if let Some(obj) = p.as_object_mut() {
                        obj.remove("hand");
                    }
                }
            }
            if let Some(objects) = stripped.get_mut("objects").and_then(|v| v.as_object_mut()) {
                if let Some(entry) = objects.remove(&counterspell.0.to_string()) {
                    let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    assert!(
                        name.is_empty() || name == "Hidden Card",
                        "CR 400.2 ({label}): hidden hand object must be redacted, got {entry}"
                    );
                }
            }
            let mut leak_paths = Vec::new();
            find_json_paths_with_object_id(&stripped, counterspell, "$", &mut leak_paths);
            assert!(
                leak_paths.is_empty(),
                "CR 400.2 ({label}): pitched card ID {} leaked at {leak_paths:?}",
                counterspell.0
            );
        }

        // Cancel the cast: Counterspell stays in P0's hand and remains hidden.
        runner
            .act(GameAction::CancelCast)
            .expect("canceling Force of Will at ManaPayment must succeed");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        assert_eq!(runner.state().objects[&force].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&counterspell].zone, Zone::Hand);

        let opponent_after_cancel = filter_state_for_viewer(runner.state(), P1);
        let cancel_json =
            serde_json::to_string(&opponent_after_cancel).expect("serialize after cancel");
        assert!(
            !cancel_json.contains("Counterspell"),
            "CR 400.2: canceled pitch card identity leaked to opponent"
        );
        assert!(opponent_after_cancel.pending_cast.is_none());
    }

    // (2) Completing the cast pays {3}, exiles Counterspell, and makes it public.
    {
        let ForceOfWillBoard {
            mut runner,
            force,
            bolt,
            counterspell,
            islands,
        } = force_of_will_board(true, 3, false);

        let (waiting, _) = start_manual_force_pitch(&mut runner, force, bolt, counterspell);
        assert!(matches!(
            waiting,
            WaitingFor::ManaPayment { player: P0, .. }
        ));

        for island in islands {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: island,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("tapping Island for Trinisphere's {3} must succeed");
        }
        runner
            .act(GameAction::PassPriority)
            .expect("committing Force of Will with {3} paid must succeed");
        let WaitingFor::PayCost {
            ref choices,
            kind:
                PayCostKind::ExileFromZone {
                    zone: ExileCostSourceZone::Hand,
                },
            ..
        } = runner.state().waiting_for
        else {
            panic!("expected pitch choice")
        };
        assert_eq!(choices, &[counterspell]);
        runner
            .act(GameAction::SelectCards {
                cards: vec![counterspell],
            })
            .unwrap();

        assert_cast_committed(&runner, force);
        assert_eq!(runner.state().objects[&counterspell].zone, Zone::Exile);

        let opponent_after_commit = filter_state_for_viewer(runner.state(), P1);
        let exiled = opponent_after_commit
            .objects
            .get(&counterspell)
            .expect("exiled Counterspell must be visible to opponent");
        assert_eq!(exiled.zone, Zone::Exile);
        assert_eq!(exiled.name, "Counterspell");
    }
}

/// CR 118.9d + CR 601.2h + CR 701.61a: Escaping Feed the Cycle via Underworld
/// Breach with six Swamps in the graveyard, no Food, and {1}{B} floating owes
/// both forage (exile 3) and escape (exile 3). The second exile prompt must
/// offer only the three unreserved Swamps, reject any already-exiled Swamp, exile
/// six distinct cards at commit, emit one Forage event, and commit the spell.
#[test]
fn escape_feed_the_cycle_reserves_first_three_cards_and_exiles_six_distinct() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let spell = scenario
        .add_spell_to_graveyard(P0, "Feed the Cycle", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .with_color(vec![ManaColor::Black])
        .from_oracle_text(FEED_THE_CYCLE)
        .id();
    let swamps: Vec<ObjectId> = (0..6)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&spell].card_id;
    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("escaping Feed the Cycle must start")
        .events;
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        events.extend(choose_target(&mut runner, bears));
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ) {
        events.extend(
            runner
                .act(GameAction::DecideOptionalCost { index: 0 })
                .expect("forage branch must be selectable")
                .events,
        );
    }
    assert!(swamps
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));

    // First exile prompt (forage): all 6 Swamps are eligible.
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count: 3,
        min_count: 3,
        choices: first_choices,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected first 3-card graveyard exile prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(first_choices.len(), 6);
    assert!(swamps.iter().all(|id| first_choices.contains(id)));

    let first_three: Vec<ObjectId> = swamps[..3].to_vec();
    let last_three: Vec<ObjectId> = swamps[3..].to_vec();
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: first_three.clone(),
            })
            .expect("selecting first three Swamps must succeed")
            .events,
    );

    // Second exile prompt (escape): ONLY the three unreserved Swamps are offered.
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count: 3,
        min_count: 3,
        choices: second_choices,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected second 3-card graveyard exile prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        second_choices.len(),
        3,
        "CR 118.3 + CR 601.2h: second prompt must offer only the 3 unreserved cards, got {second_choices:?}"
    );
    assert!(
        first_three.iter().all(|id| !second_choices.contains(id)),
        "CR 118.3: already-exiled cards must not be re-offered: {second_choices:?}"
    );
    assert!(
        last_three.iter().all(|id| second_choices.contains(id)),
        "the 3 remaining Swamps must all be offered: {second_choices:?}"
    );
    assert!(
        first_three
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "CR 601.2h: the first three Swamps have paid the first cost"
    );

    // Attempting to submit the already-exiled Swamps must be rejected.
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: first_three.clone(),
            })
            .is_err(),
        "CR 601.2h: re-submitting reserved cards for the second exile cost must fail"
    );

    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: last_three.clone(),
            })
            .expect("selecting the three unreserved Swamps must commit Feed the Cycle")
            .events,
    );

    assert_cast_committed(&runner, spell);
    assert!(
        swamps
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "all six distinct Swamps must be exiled"
    );
    assert_eq!(
        forage_event_count(&events),
        1,
        "CR 701.61a: escaping Feed the Cycle with forage publishes exactly one Forage event"
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "resolved Feed the Cycle must destroy Grizzly Bears"
    );
}

/// CR 118.3 + CR 118.9d + CR 601.2b + CR 601.2h: Escaping Feed the Cycle via
/// Underworld Breach with only five Swamps in the graveyard (no Food, `{B}{B}`
/// floating) cannot complete either branch alongside escape: forage+escape
/// requires six distinct graveyard cards, and paying `{B}` requires `{1}{B}{B}`.
/// Branch preview therefore rejects the cast upfront (and `legal_actions` does
/// not offer it) instead of opening a doomed forage prompt.
#[test]
fn escape_feed_the_cycle_with_five_graveyard_cards_and_two_mana_is_uncastable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let spell = scenario
        .add_spell_to_graveyard(P0, "Feed the Cycle", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .with_color(vec![ManaColor::Black])
        .from_oracle_text(FEED_THE_CYCLE)
        .id();
    let swamps: Vec<ObjectId> = (0..5)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
    let mut runner = scenario.build();

    assert!(
        !legal_actions(runner.state()).iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == spell
        )),
        "CR 118.3 + CR 118.9d: escaping Feed the Cycle with 5 Swamps, no Food, and only 2 mana must not be offered"
    );
    let card_id = runner.state().objects[&spell].card_id;
    let err = runner.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        err.is_err(),
        "CR 118.3 + CR 118.9d: direct CastSpell with neither branch payable alongside escape must be rejected"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(swamps
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
}

/// CR 702.51a + CR 702.138a + CR 601.2g-h: Escaping Gather Courage via
/// Underworld Breach carries a deferred exile selection into the payment step
/// through the shared payment classifier, preserving `ConvokeMode::Convoke`.
/// Tapping Grizzly Bears pays {G}, exiles the three escape cards at commit,
/// leaves the Forest untapped, and resolves +2/+2 onto Grizzly Bears.
#[test]
fn escape_gather_courage_preserves_convoke_and_leaves_forest_untapped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_color(vec![ManaColor::Green])
        .id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let spell = scenario
        .add_spell_to_graveyard(P0, "Gather Courage", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Green],
        })
        .with_color(vec![ManaColor::Green])
        .from_oracle_text_with_keywords(&["Convoke"], GATHER_COURAGE_BODY)
        .id();
    let fodder: Vec<ObjectId> = (0..3)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("escaping Gather Courage must start");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        choose_target(&mut runner, bears);
    }

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment {
            player: P0,
            convoke_mode: Some(ConvokeMode::Convoke),
        },
        "CR 702.51a: queued escape cast must preserve ConvokeMode::Convoke"
    );
    let convoke_action = GameAction::TapForConvoke {
        object_id: bears,
        mana_type: ManaType::Green,
    };
    assert!(
        legal_actions(runner.state()).contains(&convoke_action),
        "CR 702.51a: legal_actions must offer TapForConvoke for Grizzly Bears"
    );
    runner
        .act(convoke_action)
        .expect("tapping Grizzly Bears for convoke {G} must succeed");
    runner
        .act(GameAction::PassPriority)
        .expect("committing convoked escaped Gather Courage must succeed");
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count: 3,
        min_count: 3,
        ref choices,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected escape 3-card exile prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, &fodder);
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("selecting three escape cards finishes the convoked spell");

    assert_cast_committed(&runner, spell);
    assert!(
        runner.state().objects[&bears].tapped,
        "Grizzly Bears must be tapped for convoke"
    );
    assert!(
        !runner.state().objects[&forest].tapped,
        "CR 702.51a: Forest must remain untapped when convoke paid {{G}}"
    );
    assert!(
        fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "CR 702.138a: the three escape cards must be exiled at commit"
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(4)
    );
    assert_eq!(
        runner.state().objects[&bears].toughness(Reader::Outside),
        Some(4)
    );
}

/// CR 601.2g + CR 118.5 + CR 616.1: A manual Force of Will pitch cast at {0}
/// (no Trinisphere, untapped Island present) has no mana payment in its total
/// cost, so it must commit directly without opening a `ManaPayment` window,
/// while still preserving any competing replacement prompt on the exile move.
#[test]
fn manual_zero_mana_pitch_cast_commits_without_mana_payment_window() {
    // (1) Unreplaced {0} pitch cast commits directly with Island untouched.
    {
        let ForceOfWillBoard {
            mut runner,
            force,
            bolt,
            counterspell,
            islands,
        } = force_of_will_board(false, 1, false);
        let life_before = runner.state().players[0].life;

        let (waiting, _) = start_manual_force_pitch(&mut runner, force, bolt, counterspell);
        assert!(
            !matches!(waiting, WaitingFor::ManaPayment { .. }),
            "CR 601.2g: a {{0}} pitch cast must not open a ManaPayment window, got {waiting:?}"
        );
        assert_cast_committed(&runner, force);
        assert_eq!(
            runner.state().objects[&counterspell].zone,
            Zone::Exile,
            "Counterspell must be exiled by the direct commit"
        );
        assert_eq!(
            runner.state().players[0].life,
            life_before - 1,
            "Force of Will's 1 life cost must be paid"
        );
        assert!(
            !runner.state().objects[&islands[0]].tapped,
            "untapped Island must remain untapped on a {{0}} cast"
        );
    }

    // (2) Competing exile replacement effects on the {0} pitch cast pause at
    // `ReplacementChoice` directly (still no `ManaPayment` window) and commit
    // once ordered.
    {
        let ForceOfWillBoard {
            mut runner,
            force,
            bolt,
            counterspell,
            islands,
        } = force_of_will_board(false, 1, true);

        let (waiting, _) = start_manual_force_pitch(&mut runner, force, bolt, counterspell);
        assert!(
            matches!(waiting, WaitingFor::ReplacementChoice { .. }),
            "CR 601.2g + CR 616.1: competing exile replacements on a {{0}} pitch cast must pause at ReplacementChoice without ManaPayment, got {waiting:?}"
        );
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("ordering competing exile replacements must commit Force of Will");
        assert_cast_committed(&runner, force);
        assert_eq!(runner.state().objects[&counterspell].zone, Zone::Exile);
        assert!(!runner.state().objects[&islands[0]].tapped);
    }
}

/// Verbatim Oracle text (Scryfall, `{R/G}` 1/1 Creature — Human Druid).
const WILD_CANTOR: &str = "Sacrifice this creature: Add one mana of any color.";

/// Verbatim Oracle text (Scryfall, `{3}` Artifact).
const PHYREXIAN_ALTAR: &str = "Sacrifice a creature: Add one mana of any color.";

/// Verbatim Oracle text (Scryfall, `{7}{U}{U}{U}` Enchantment).
const OMNISCIENCE: &str = "You may cast spells from your hand without paying their mana costs.";

/// CR 118.10 + CR 601.2g + CR 601.2h: The only creature available for
/// Necrotic Fumes’s exile cost cannot be sacrificed to its own mana ability (Wild
/// Cantor) during the mana-ability window. Rejecting the sacrifice leaves Wild
/// Cantor on the battlefield so Necrotic Fumes commits by exiling it.
#[test]
fn held_creature_cannot_be_sacrificed_for_mana_ability_during_necrotic_fumes() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Necrotic Fumes", false, NECROTIC_FUMES)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        })
        .id();
    let cantor = scenario
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR)
        .id();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 3)]));
    let mut runner = scenario.build();

    manual_cast(&mut runner, spell);
    choose_target(&mut runner, bears);
    assert_in_mana_payment(&runner, "before choosing Wild Cantor");
    assert_eq!(
        runner.state().objects[&cantor].zone,
        Zone::Battlefield,
        "CR 601.2g: Wild Cantor stays on the battlefield until commit"
    );
    let sac_cantor = GameAction::ActivateAbility {
        source_id: cantor,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(
        !legal_actions(runner.state()).contains(&sac_cantor),
        "CR 118.10: legal_actions must not offer sacrificing the held Wild Cantor"
    );
    assert!(
        runner.act(sac_cantor).is_err(),
        "CR 118.10: activating Wild Cantor's sacrifice mana ability while held for exile must be rejected"
    );
    assert_eq!(
        runner.state().objects[&cantor].zone,
        Zone::Battlefield,
        "rejected sacrifice must leave Wild Cantor on the battlefield"
    );
    assert_in_mana_payment(&runner, "after rejected Wild Cantor sacrifice");

    runner
        .act(GameAction::PassPriority)
        .expect("committing Necrotic Fumes with the reserved Wild Cantor must succeed");
    let WaitingFor::PayCost {
        kind: PayCostKind::ExilePermanent { .. },
        ref choices,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected exile-a-creature prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, &[cantor]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![cantor],
        })
        .expect("choosing Wild Cantor for Necrotic Fumes must succeed");

    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().objects[&cantor].zone,
        Zone::Exile,
        "CR 601.2h: commit must exile the reserved Wild Cantor"
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

/// CR 118.10 + CR 601.2g: Phyrexian Altar may sacrifice either Bear.
/// The later exile prompt must exclude the sacrificed one and reject it
/// even if submitted directly.
#[test]
fn battlefield_exile_excludes_the_creature_sacrificed_for_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Necrotic Fumes", false, NECROTIC_FUMES)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        })
        .id();
    let altar = scenario
        .add_artifact_from_oracle(P0, "Phyrexian Altar", PHYREXIAN_ALTAR)
        .id();
    let held = scenario.add_creature(P0, "Held Bear", 2, 2).id();
    let spare = scenario.add_creature(P0, "Spare Bear", 2, 2).id();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
    let mut runner = scenario.build();

    manual_cast(&mut runner, spell);
    choose_target(&mut runner, bears);
    assert_in_mana_payment(&runner, "before choosing a Bear");

    runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating Phyrexian Altar with a spare creature must succeed");
    let WaitingFor::PayCost { ref choices, .. } = runner.state().waiting_for else {
        panic!(
            "expected Phyrexian Altar sacrifice prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, &[held, spare]);
    runner
        .act(GameAction::SelectCards { cards: vec![spare] })
        .expect("sacrificing Spare Bear to Phyrexian Altar must succeed");
    // Answer Phyrexian Altar's "one mana of any color" choice if prompted.
    while !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        let next = legal_actions(runner.state())
            .into_iter()
            .next()
            .expect("color choice has a legal action");
        runner
            .act(next)
            .expect("answer Phyrexian Altar color prompt");
    }
    assert_eq!(runner.state().objects[&spare].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&held].zone, Zone::Battlefield);

    runner
        .act(GameAction::PassPriority)
        .expect("committing Necrotic Fumes with mana from Phyrexian Altar must succeed");
    let WaitingFor::PayCost { ref choices, .. } = runner.state().waiting_for else {
        panic!("expected exile")
    };
    assert_eq!(choices, &vec![held]);
    assert!(runner
        .act(GameAction::SelectCards { cards: vec![spare] })
        .is_err());
    runner
        .act(GameAction::SelectCards { cards: vec![held] })
        .expect("choosing Held Bear for Necrotic Fumes must succeed");
    assert_cast_committed(&runner, spell);
    assert_eq!(runner.state().objects[&held].zone, Zone::Exile);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

/// CR 118.9d + CR 118.10 + CR 601.2b + CR 601.2h: Escaping Feed the Cycle via
/// Underworld Breach with five Swamps in graveyard, three black mana floating,
/// and no Food cannot complete forage alongside escape (3 + 3 = 6 > 5 Swamps).
/// Branch preview therefore skips the unpayable forage branch, commits through
/// the sole payable `{B}` branch without prompting, exiles three Swamps for
/// escape, and publishes zero Forage events.
#[test]
fn escape_feed_the_cycle_with_five_swamps_and_three_black_uses_sole_pay_branch() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let cultivator = scenario
        .add_creature_from_oracle(P0, "Corpseberry Cultivator", 2, 3, CORPSEBERRY_CULTIVATOR)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_graveyard(P0, "Feed the Cycle", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .from_oracle_text(FEED_THE_CYCLE)
        .id();
    let swamps: Vec<ObjectId> = (0..5)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 3)]));
    let mut runner = scenario.build();

    let mut events = Vec::new();
    let card_id = runner.state().objects[&spell].card_id;
    events.extend(
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("escaping Feed the Cycle via {B} must begin")
            .events,
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        events.extend(choose_target(&mut runner, bears));
    }

    // CR 118.9d + CR 601.2b: Forage cannot coexist with escape on 5 Swamps and
    // no Food, so the engine must NOT open OptionalCostChoice — it applies the
    // sole payable `{B}` branch directly and prompts for escape's 3-card exile.
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count: 3,
        min_count: 3,
        ref choices,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "CR 118.9d: expected escape 3-card exile prompt directly (sole {{B}} branch), got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices.len(), 5, "all five Swamps are eligible for escape");

    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: swamps[..3].to_vec(),
            })
            .expect("selecting three Swamps for escape must commit Feed the Cycle")
            .events,
    );

    assert_cast_committed(&runner, spell);
    assert_eq!(
        forage_event_count(&events),
        0,
        "paying the {{B}} branch must publish zero Forage events"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "{{1}}{{B}} + {{B}} must spend all three black mana"
    );
    assert_eq!(
        swamps
            .iter()
            .filter(|id| runner.state().objects[id].zone == Zone::Exile)
            .count(),
        3,
        "exactly three Swamps must be exiled for escape"
    );
    assert_eq!(
        swamps
            .iter()
            .filter(|id| runner.state().objects[id].zone == Zone::Graveyard)
            .count(),
        2
    );

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!(plus_one_counters(&runner, cultivator), 0);
}

/// CR 118.9d + CR 118.10 + CR 701.61a: Sibling inner `OneOf` branch filtering —
/// escaping Feed the Cycle with five Swamps, a Food (Gingerbrute), and only
/// `{B}{B}` (two mana) makes `{B}` unaffordable and makes exile-three-forage
/// incompatible with escape's three-card exile, leaving Food-sacrifice as the
/// sole playable forage mode. The engine must go straight to the Food sacrifice
/// prompt (never offering the doomed exile-three mode), then prompt escape's
/// three Swamps, and commit with one Forage event.
#[test]
fn escape_feed_the_cycle_with_five_swamps_and_food_selects_food_forage_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let food = scenario
        .add_creature(P0, "Gingerbrute", 1, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Food", "Golem"])
        .id();
    let cultivator = scenario
        .add_creature_from_oracle(P0, "Corpseberry Cultivator", 2, 3, CORPSEBERRY_CULTIVATOR)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_graveyard(P0, "Feed the Cycle", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .from_oracle_text(FEED_THE_CYCLE)
        .id();
    let swamps: Vec<ObjectId> = (0..5)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
    let mut runner = scenario.build();

    let mut events = Vec::new();
    let card_id = runner.state().objects[&spell].card_id;
    events.extend(
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("escaping Feed the Cycle via Food forage must begin")
            .events,
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        events.extend(choose_target(&mut runner, bears));
    }

    // Neither outer Choice nor inner forage OneOf should prompt: Food sacrifice
    // is the sole mode that leaves 3 Swamps for escape.
    let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        ref choices,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "CR 118.9d + CR 701.61a: expected direct Food sacrifice prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, &vec![food]);
    events.extend(
        runner
            .act(GameAction::SelectCards { cards: vec![food] })
            .expect("selecting Gingerbrute for Food forage must succeed")
            .events,
    );

    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        count: 3,
        min_count: 3,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected escape 3-card exile prompt after Food selection, got {:?}",
            runner.state().waiting_for
        );
    };
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: swamps[..3].to_vec(),
            })
            .expect("selecting three Swamps for escape must commit")
            .events,
    );

    assert_cast_committed(&runner, spell);
    assert_eq!(runner.state().objects[&food].zone, Zone::Graveyard);
    assert_eq!(
        swamps
            .iter()
            .filter(|id| runner.state().objects[id].zone == Zone::Exile)
            .count(),
        3
    );
    assert_eq!(forage_event_count(&events), 1);
    runner.advance_until_stack_empty();
    assert_eq!(plus_one_counters(&runner, cultivator), 1);
}

/// CR 601.2g + CR 118.5 + CR 616.1 + CR 701.61a: Casting Feed the Cycle via
/// Omniscience (`{0}`) in manual mana mode and foraging by sacrificing
/// Gingerbrute has no mana payment in its locked total cost. It must commit
/// directly after the Food selection (no `ManaPayment` prompt, untapped Swamp
/// untouched, one Forage event), and when competing replacements apply to the
/// sacrifice it must pause directly at `ReplacementChoice` and publish one
/// Forage event once settled.
#[test]
fn manual_zero_mana_food_forage_commits_without_mana_payment_window() {
    let build_board = |with_competing_replacements: bool| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
            .add_enchantment_from_oracle(P0, "Omniscience", OMNISCIENCE)
            .with_mana_cost(ManaCost::Cost {
                generic: 7,
                shards: vec![
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                ],
            });
        let gingerbrute = scenario
            .add_creature(P0, "Gingerbrute", 1, 1)
            .as_artifact_creature()
            .with_subtypes(vec!["Food", "Golem"])
            .id();
        let swamp = scenario.add_basic_land(P0, ManaColor::Black);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Feed the Cycle", true, FEED_THE_CYCLE)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Black],
            })
            .id();
        if with_competing_replacements {
            for _ in 0..2 {
                scenario.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
            }
        }
        (scenario.build(), spell, gingerbrute, swamp)
    };

    let drive_to_food_selection =
        |runner: &mut GameRunner, spell: ObjectId, gingerbrute: ObjectId| -> Vec<GameEvent> {
            let mut events = manual_cast(runner, spell);
            let mut guard = 0;
            while !matches!(
                runner.state().waiting_for,
                WaitingFor::PayCost {
                    kind: PayCostKind::Sacrifice,
                    ..
                }
            ) {
                guard += 1;
                assert!(
                    guard < 10,
                    "unexpected prompt {:?}",
                    runner.state().waiting_for
                );
                let action = match &runner.state().waiting_for {
                    // Omniscience free-cast alternative or Feed's forage-vs-{B} choice:
                    // option 0 elects Omniscience (`{0}`) and option 0 elects forage.
                    WaitingFor::OptionalCostChoice { .. } => {
                        GameAction::DecideOptionalCost { index: 0 }
                    }
                    WaitingFor::TargetSelection { .. } => {
                        events.extend(choose_target(runner, gingerbrute));
                        continue;
                    }
                    other => panic!("unexpected prompt before Food sacrifice: {other:?}"),
                };
                events.extend(runner.act(action).expect("advance cast prompt").events);
            }
            events.extend(
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![gingerbrute],
                    })
                    .expect("selecting Gingerbrute for Food forage must succeed")
                    .events,
            );
            events
        };

    // (1) Unreplaced {0} Food forage commits directly with no ManaPayment window.
    {
        let (mut runner, spell, gingerbrute, swamp) = build_board(false);
        let events = drive_to_food_selection(&mut runner, spell, gingerbrute);
        assert!(
            !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "CR 601.2g: zero-mana Food forage must not open a ManaPayment prompt, got {:?}",
            runner.state().waiting_for
        );
        assert_cast_committed(&runner, spell);
        assert_eq!(
            runner.state().objects[&gingerbrute].zone,
            Zone::Graveyard,
            "Gingerbrute must be sacrificed at commit"
        );
        assert!(
            !runner.state().objects[&swamp].tapped,
            "untapped Swamp must remain untapped on a {{0}} cast"
        );
        assert_eq!(forage_event_count(&events), 1);
    }

    // (2) Competing Rest in Peace replacements on the {0} Food sacrifice pause
    // directly at ReplacementChoice (still no ManaPayment window), publish zero
    // Forage events while paused, and commit with one Forage event once ordered.
    {
        let (mut runner, spell, gingerbrute, swamp) = build_board(true);
        let mut events = drive_to_food_selection(&mut runner, spell, gingerbrute);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "CR 601.2g + CR 616.1: competing replacements on {{0}} Food forage must pause at ReplacementChoice without ManaPayment, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            forage_event_count(&events),
            0,
            "Forage must not publish before the replacement settles"
        );
        assert!(!runner.state().objects[&swamp].tapped);

        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("ordering Rest in Peace replacements must commit Feed the Cycle")
                .events,
        );
        assert_cast_committed(&runner, spell);
        assert_eq!(runner.state().objects[&gingerbrute].zone, Zone::Exile);
        assert!(!runner.state().objects[&swamp].tapped);
        assert_eq!(forage_event_count(&events), 1);
    }
}

/// CR 118.10 + CR 601.2g: auto-tap and a manual bulk mana choice must
/// leave a Wild Cantor for the queued battlefield exile.
#[test]
fn held_cantor_excluded_from_auto_tap_and_bulk_mana_siblings() {
    // (1) Auto-tap must leave one of two Cantors for exile.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Necrotic Fumes", false, NECROTIC_FUMES)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            })
            .id();
        // Auto-tap breaks a tie in battlefield order. Put the mana
        // source first now that no exile selection precedes auto-tap.
        let cantor2 = scenario
            .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR)
            .id();
        let cantor1 = scenario
            .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR)
            .id();
        let _swamp1 = scenario.add_basic_land(P0, ManaColor::Black);
        let _swamp2 = scenario.add_basic_land(P0, ManaColor::Black);
        let mut runner = scenario.build();

        cast(&mut runner, spell);
        choose_target(&mut runner, bears);
        runner
            .act(GameAction::SelectCards {
                cards: vec![cantor1],
            })
            .expect("auto-paying Necrotic Fumes must sacrifice Wild Cantor #2 and exile #1");

        assert_cast_committed(&runner, spell);
        assert_eq!(
            runner.state().objects[&cantor1].zone,
            Zone::Exile,
            "held Wild Cantor #1 must be exiled for Necrotic Fumes"
        );
        assert_eq!(
            runner.state().objects[&cantor2].zone,
            Zone::Graveyard,
            "unreserved Wild Cantor #2 must be sacrificed by auto-tap"
        );
    }

    // (2) Once Cantor #2 pays for mana, #1 must be left for exile.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Necrotic Fumes", false, NECROTIC_FUMES)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            })
            .id();
        let cantor1 = scenario
            .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR)
            .id();
        let cantor2 = scenario
            .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR)
            .id();
        scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
        let mut runner = scenario.build();

        manual_cast(&mut runner, spell);
        choose_target(&mut runner, bears);
        assert_in_mana_payment(&runner, "before activating Wild Cantor #2");

        runner
            .act(GameAction::ActivateAbility {
                source_id: cantor2,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activating unreserved Wild Cantor #2 must prompt for color");
        let WaitingFor::ChooseManaColor {
            context: engine::types::game_state::ManaChoiceContext::ManaAbility(ref pending),
            ..
        } = runner.state().waiting_for
        else {
            panic!(
                "expected ChooseManaColor for Wild Cantor #2, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(
            !pending.batch_siblings.contains(&cantor1),
            "CR 118.10: held Wild Cantor #1 must not appear in bulk batch_siblings: {:?}",
            pending.batch_siblings
        );

        let choose_color = legal_actions(runner.state())
            .into_iter()
            .next()
            .expect("color choice has a legal action");
        runner
            .act(choose_color)
            .expect("completing Wild Cantor #2 mana ability must return to ManaPayment");
        assert_eq!(runner.state().objects[&cantor2].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&cantor1].zone, Zone::Battlefield);

        runner
            .act(GameAction::PassPriority)
            .expect("committing Necrotic Fumes must exile Wild Cantor #1");
        runner
            .act(GameAction::SelectCards {
                cards: vec![cantor1],
            })
            .expect("choose Wild Cantor #1 after paying mana");
        assert_cast_committed(&runner, spell);
        assert_eq!(runner.state().objects[&cantor1].zone, Zone::Exile);
    }
}

/// Verbatim Oracle text (Scryfall, `{R}` Instant).
const SONIC_SEIZURE: &str = "As an additional cost to cast this spell, discard a card at random.\nSonic Seizure deals 3 damage to any target.";

/// Adds printed Wrenn and Six to `scenario` at loyalty 7 (`add_real_card` would
/// enter it at its printed 3), builds, and activates its −7, so P0 has the
/// emblem "Instant and sorcery cards in your graveyard have retrace."
fn build_with_wrenn_and_six_emblem(mut scenario: GameScenario) -> GameRunner {
    let wrenn_text = crate::support::shared_card_db()
        .expect("integration fixture")
        .get_face_by_name("Wrenn and Six")
        .and_then(|face| face.oracle_text.as_deref())
        .expect("Wrenn and Six's Oracle text");
    let wrenn = scenario
        .add_planeswalker_from_oracle(P0, "Wrenn and Six", "Wrenn", 7, wrenn_text)
        .id();
    let mut runner = scenario.build();
    let ultimate = runner.state().objects[&wrenn]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -7 })))
        .expect("Wrenn and Six's emblem ability");
    runner.activate(wrenn, ultimate).resolve();
    assert!(
        runner.state().command_zone.iter().any(|id| {
            let object = &runner.state().objects[id];
            object.is_emblem && object.controller == P0
        }),
        "the −7 gives P0 the retrace emblem"
    );
    runner
}

/// P0 with Sonic Seizure in `seizure_zone`, `hand` (each a land when `true`)
/// in hand, and one Mountain. With `retrace` P0 has Wrenn and Six's emblem;
/// with `omniscience`, Omniscience is in play.
fn sonic_seizure_board(
    seizure_zone: Zone,
    hand: &[bool],
    retrace: bool,
    omniscience: bool,
) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if omniscience {
        scenario.add_enchantment_from_oracle(P0, "Omniscience", OMNISCIENCE);
    }
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let red = ManaCost::Cost {
        generic: 0,
        shards: vec![ManaCostShard::Red],
    };
    let seizure = match seizure_zone {
        Zone::Graveyard => scenario
            .add_spell_to_graveyard(P0, "Sonic Seizure", true)
            .from_oracle_text(SONIC_SEIZURE)
            .with_mana_cost(red)
            .id(),
        Zone::Hand => scenario
            .add_spell_to_hand_from_oracle(P0, "Sonic Seizure", true, SONIC_SEIZURE)
            .with_mana_cost(red)
            .id(),
        other => panic!("Sonic Seizure is staged in a hand or graveyard, not {other:?}"),
    };
    let hand = hand
        .iter()
        .map(|&land| {
            if land {
                scenario.add_land_to_hand(P0, "Swamp").id()
            } else {
                scenario
                    .add_spell_to_hand_from_oracle(P0, "Counterspell", true, COUNTERSPELL)
                    .with_mana_cost(ManaCost::Cost {
                        generic: 0,
                        shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                    })
                    .id()
            }
        })
        .collect();
    let runner = if retrace {
        build_with_wrenn_and_six_emblem(scenario)
    } else {
        scenario.build()
    };
    (runner, seizure, hand, mountain)
}

fn offers_cast(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

fn discards_of(events: &[GameEvent], card: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::Discarded { object_id, .. } if *object_id == card),
        )
        .count()
}

/// How a driven Sonic Seizure cast ended.
struct SeizureDrive {
    events: Vec<GameEvent>,
    prompts: Vec<&'static str>,
    /// The engine refused an answer (the cast can't be completed).
    refused: bool,
}

/// Drive Sonic Seizure's cast through its public prompts, aimed at P1,
/// discarding `land` for retrace when that prompt opens and paying mana with
/// `mountain`, until the cast is back at priority or an answer is refused.
fn drive_sonic_seizure(
    runner: &mut GameRunner,
    seizure: ObjectId,
    land: Option<ObjectId>,
    mountain: ObjectId,
) -> SeizureDrive {
    let card_id = runner.state().objects[&seizure].card_id;
    let mut drive = SeizureDrive {
        events: Vec::new(),
        prompts: Vec::new(),
        refused: false,
    };
    let mut action = GameAction::CastSpell {
        object_id: seizure,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Manual,
    };
    for _ in 0..12 {
        match runner.act(action) {
            Ok(result) => drive.events.extend(result.events),
            Err(_) => {
                drive.refused = true;
                return drive;
            }
        }
        let waiting_for = runner.state().waiting_for.clone();
        drive.prompts.push(waiting_for.variant_name());
        action = match waiting_for {
            WaitingFor::Priority { .. } => return drive,
            // Retrace from the graveyard; Omniscience's free cast from hand.
            WaitingFor::CastingVariantChoice { options, .. } => GameAction::ChooseCastingVariant {
                index: options
                    .iter()
                    .position(|option| {
                        option.variant == CastingVariant::Retrace
                            || (land.is_none() && option.mana_cost.mana_value() == 0)
                    })
                    .unwrap_or_else(|| panic!("no retrace or free option: {options:?}")),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                choices,
                ..
            } => {
                let land = land.expect("only retrace prompts for a discard");
                assert!(
                    choices.contains(&land),
                    "retrace offers the land: {choices:?}"
                );
                GameAction::SelectCards { cards: vec![land] }
            }
            // CR 601.2g: tap the Mountain for {R}, then finish paying.
            WaitingFor::ManaPayment { .. } => {
                match engine::game::mana_sources::activatable_mana_source_selections(
                    runner.state(),
                    P0,
                )
                .into_iter()
                .find(|selection| selection.source.object_id == mountain)
                {
                    Some(selection) => GameAction::TapLandForMana {
                        selection,
                        payment_mode: CastPaymentMode::Auto,
                    },
                    None => GameAction::PassPriority,
                }
            }
            other => panic!("unexpected Sonic Seizure prompt {other:?}"),
        };
    }
    panic!(
        "Sonic Seizure's cast did not return to priority: {:?}",
        drive.prompts
    );
}

/// CR 702.81a + CR 601.2h + CR 701.9b: retraced Sonic Seizure owes two discards
/// — the chosen land for retrace, paid in CR 601.2h's first group, then one
/// card at random, paid in its second group. With only a Swamp in hand, the one card can't pay both: the cast is
/// not offered, and announcing it anyway discards nothing and never reaches
/// the stack (CR 734.1). With a Swamp and a second card, the land pays retrace
/// and the random discard takes the other card: each is discarded exactly
/// once, and the cast commits.
#[test]
fn retraced_sonic_seizure_needs_a_card_for_each_discard() {
    let (mut runner, seizure, hand, mountain) =
        sonic_seizure_board(Zone::Graveyard, &[true], true, false);
    let swamp = hand[0];
    assert!(
        !offers_cast(&runner, seizure),
        "CR 601.2h: one card can't pay both discards"
    );
    let drive = drive_sonic_seizure(&mut runner, seizure, Some(swamp), mountain);
    assert_eq!(discards_of(&drive.events, swamp), 0, "{:?}", drive.prompts);
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&seizure].zone, Zone::Graveyard);
    assert!(
        drive.refused || matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the one-card cast is refused or reversed: {:?}",
        drive.prompts
    );

    let (mut runner, seizure, hand, mountain) =
        sonic_seizure_board(Zone::Graveyard, &[true, false], true, false);
    let (swamp, spare) = (hand[0], hand[1]);
    assert!(
        offers_cast(&runner, seizure),
        "reach: a land and a spare card"
    );
    let drive = drive_sonic_seizure(&mut runner, seizure, Some(swamp), mountain);
    assert!(!drive.refused, "{:?}", drive.prompts);
    assert_cast_committed(&runner, seizure);
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&spare].zone, Zone::Graveyard);
    assert_eq!(discards_of(&drive.events, swamp), 1);
    assert_eq!(discards_of(&drive.events, spare), 1);
}

/// CR 601.2g + CR 118.5: Sonic Seizure cast for free with Omniscience has a
/// locked total of `{0}` and a commit-time random discard. No mana is owed, so
/// no mana-ability window opens: the cast commits directly, discarding the
/// spare Swamp once, and the Mountain stays untapped.
#[test]
fn free_sonic_seizure_discards_at_random_without_a_mana_window() {
    let (mut runner, seizure, hand, mountain) =
        sonic_seizure_board(Zone::Hand, &[true], false, true);
    let swamp = hand[0];
    let drive = drive_sonic_seizure(&mut runner, seizure, None, mountain);
    assert!(!drive.refused, "{:?}", drive.prompts);
    assert!(
        !drive.prompts.contains(&"ManaPayment"),
        "CR 601.2g: no mana-ability window at {{0}}: {:?}",
        drive.prompts
    );
    assert_cast_committed(&runner, seizure);
    assert_eq!(discards_of(&drive.events, swamp), 1);
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Graveyard);
    assert!(!runner.state().objects[&mountain].tapped);
}

const SKELETAL_SCRYING: &str = "As an additional cost to cast this spell, exile X cards from your graveyard.\nYou draw X cards and you lose X life.";

/// Underworld Breach, `{X}{B}` Skeletal Scrying in P0's graveyard beside
/// `swamps` Swamps and two library cards, with `pool` floating.
fn skeletal_scrying_escape_board(
    swamps: usize,
    pool: &[(ManaType, usize)],
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let spell = scenario
        .add_spell_to_graveyard(P0, "Skeletal Scrying", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X, ManaCostShard::Black],
        })
        .with_color(vec![ManaColor::Black])
        .from_oracle_text(SKELETAL_SCRYING)
        .id();
    let swamps = (0..swamps)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    for i in 0..2 {
        scenario.add_card_to_library_top(P0, &format!("Library Card {i}"));
    }
    scenario.with_mana_pool(P0, mana(pool));
    (scenario.build(), spell, swamps)
}

/// Answer every graveyard exile prompt of an announced cast with the first
/// `count` offered cards, returning each prompt's selection in order.
fn pay_graveyard_exile_prompts(runner: &mut GameRunner) -> Vec<Vec<ObjectId>> {
    let mut selections = Vec::new();
    for _ in 0..4 {
        let WaitingFor::PayCost {
            kind:
                PayCostKind::ExileFromZone {
                    zone: ExileCostSourceZone::Graveyard,
                },
            count,
            choices,
            ..
        } = runner.state().waiting_for.clone()
        else {
            break;
        };
        let cards: Vec<ObjectId> = choices.into_iter().take(count).collect();
        assert_eq!(
            cards.len(),
            count,
            "each exile prompt must offer enough cards"
        );
        runner
            .act(GameAction::SelectCards {
                cards: cards.clone(),
            })
            .expect("exiling offered graveyard cards must be accepted");
        selections.push(cards);
    }
    selections
}

/// CR 107.3a + CR 118.9d + CR 601.2b + CR 601.2h: escaping Skeletal Scrying
/// with Underworld Breach owes "exile X cards from your graveyard" beside
/// escape's "exile three other cards". X is announced after the cast is
/// offered, so the offer must not refuse the shared graveyard: with four
/// Swamps and `{1}{B}`, X=1 pays one Swamp for Scrying and three for escape.
#[test]
fn escape_skeletal_scrying_offers_x_and_exiles_four_distinct_swamps() {
    let (mut runner, spell, swamps) =
        skeletal_scrying_escape_board(4, &[(ManaType::Black, 1), (ManaType::Colorless, 1)]);
    assert!(
        offers_cast(&runner, spell),
        "CR 118.9d: the escape cast is payable at X=1 and must be offered"
    );
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("escaping Skeletal Scrying must start");
    let WaitingFor::ChooseXValue { min, max, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "CR 601.2b: expected the X announcement, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        min <= 1 && 1 <= max,
        "X=1 must be announceable: {min}..={max}"
    );
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("announcing X=1 must be accepted");

    let selections = pay_graveyard_exile_prompts(&mut runner);
    let mut counts: Vec<usize> = selections.iter().map(Vec::len).collect();
    counts.sort_unstable();
    assert_eq!(
        counts,
        vec![1, 3],
        "CR 601.2h: one Swamp pays X=1 and three pay escape: {selections:?}"
    );
    let mut exiled: Vec<ObjectId> = selections.into_iter().flatten().collect();
    exiled.sort_unstable();
    exiled.dedup();
    assert_eq!(exiled.len(), 4, "CR 118.3: four distinct Swamps");

    assert_cast_committed(&runner, spell);
    assert!(
        swamps
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "all four Swamps must be exiled"
    );
}

/// CR 118.3 + CR 601.2h: the X leg's minimum still counts. With three Swamps
/// the escape cast is offered (X=0 leaves three for escape), but with two no X
/// can pay escape's three-card exile, so it is not offered.
#[test]
fn escape_skeletal_scrying_reserves_escape_cards_beside_x() {
    let (runner, spell, _) =
        skeletal_scrying_escape_board(3, &[(ManaType::Black, 1), (ManaType::Colorless, 1)]);
    assert!(
        offers_cast(&runner, spell),
        "X=0 leaves three Swamps for escape"
    );
    let (runner, spell, _) =
        skeletal_scrying_escape_board(2, &[(ManaType::Black, 1), (ManaType::Colorless, 1)]);
    assert!(
        !offers_cast(&runner, spell),
        "CR 601.2h: two Swamps can't pay escape's three-card exile at any X"
    );
}

/// CR 107.3a + CR 118.9d + CR 601.2b + CR 601.2h: the X announcement is capped
/// by the cards escape leaves. Five Swamps and `{4}{B}` would allow X=4 by mana
/// and X=5 by graveyard size, but escape takes three of the five, so X=2 is the
/// largest payable X; X=3 is refused, and X=2 exiles five distinct Swamps.
#[test]
fn escape_skeletal_scrying_caps_x_at_the_cards_escape_leaves() {
    let (mut runner, spell, swamps) =
        skeletal_scrying_escape_board(5, &[(ManaType::Black, 1), (ManaType::Colorless, 4)]);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("escaping Skeletal Scrying must start");
    let WaitingFor::ChooseXValue { max, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "CR 601.2b: expected the X announcement, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(max, 2, "CR 601.2h: escape needs three of the five Swamps");
    assert!(
        runner.act(GameAction::ChooseX { value: 3 }).is_err(),
        "X=3 would leave two Swamps for escape's three-card exile"
    );
    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("announcing X=2 must be accepted");
    let selections = pay_graveyard_exile_prompts(&mut runner);
    let mut counts: Vec<usize> = selections.iter().map(Vec::len).collect();
    counts.sort_unstable();
    assert_eq!(counts, vec![2, 3], "{selections:?}");
    assert_cast_committed(&runner, spell);
    assert!(
        swamps
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "CR 118.3: all five distinct Swamps must be exiled"
    );
}

/// Verbatim Oracle text (Scryfall, `{X}{U}{R}` Sorcery).
const SUMMONS_OF_SARUMAN: &str = "Amass Orcs X. Mill X cards. You may cast an instant or sorcery spell with mana value X or less from among them without paying its mana cost. (To amass Orcs X, put X +1/+1 counters on an Army you control. It's also an Orc. If you don't control an Army, create a 0/0 black Orc Army creature token first.)\nFlashback—{3}{U}{R}, Exile X cards from your graveyard.";

/// Verbatim Oracle text (Scryfall, `{6}{B}{B}` 4/4 Legendary Creature — Zombie Turtle).
const GOREX_THE_TOMBSHELL: &str = "As an additional cost to cast this spell, you may exile any number of creature cards from your graveyard. This spell costs {2} less to cast for each card exiled this way.\nDeathtouch\nWhenever Gorex attacks or dies, choose a card at random exiled with Gorex and put that card into its owner's hand.";

/// Verbatim Oracle text (Scryfall, `{G}{G}` Sorcery).
const NOSTALGIC_DREAMS: &str = "As an additional cost to cast this spell, discard X cards.\nReturn X target cards from your graveyard to your hand. Exile Nostalgic Dreams.";

/// Verbatim Oracle text (Scryfall, `{R}{R}` Sorcery).
const DEVASTATING_DREAMS: &str = "As an additional cost to cast this spell, discard X cards at random.\nEach player sacrifices X lands of their choice. Devastating Dreams deals X damage to each creature.";

/// Verbatim Oracle text (Scryfall, `{3}{G}` Instant).
const LIVING_DESTINY: &str = "As an additional cost to cast this spell, reveal a creature card from your hand.\nYou gain life equal to the revealed card's mana value.";

fn start_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast must start");
}

fn announced_x_max(runner: &GameRunner) -> u32 {
    match runner.state().waiting_for {
        WaitingFor::ChooseXValue { max, .. } => max,
        ref other => panic!("CR 601.2b: expected the X announcement, got {other:?}"),
    }
}

fn counterspell_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Counterspell", true, COUNTERSPELL)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .id()
}

/// Wrenn and Six's emblem, Nostalgic Dreams and `targets` lands in P0's
/// graveyard, and a Swamp (the hand's only land, added first) beside
/// `counterspells` Counterspells in hand, with `{G}{G}` floating.
fn retraced_nostalgic_dreams_board(
    targets: usize,
    counterspells: usize,
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_graveyard(P0, "Nostalgic Dreams", false)
        .from_oracle_text(NOSTALGIC_DREAMS)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        })
        .id();
    for i in 0..targets {
        scenario.add_land_to_graveyard(P0, &format!("Forest {i}"));
    }
    let swamp = scenario.add_land_to_hand(P0, "Swamp").id();
    let spells = (0..counterspells)
        .map(|_| counterspell_in_hand(&mut scenario))
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Green, 2)]));
    (
        build_with_wrenn_and_six_emblem(scenario),
        spell,
        swamp,
        spells,
    )
}

/// Declare each target slot's first not-yet-chosen legal target.
fn declare_distinct_targets(runner: &mut GameRunner) {
    let mut chosen: Vec<TargetRef> = Vec::new();
    while let WaitingFor::TargetSelection { selection, .. } = runner.state().waiting_for.clone() {
        let target = selection
            .current_legal_targets
            .iter()
            .find(|t| !chosen.contains(t))
            .cloned();
        chosen.extend(target.clone());
        runner
            .act(GameAction::ChooseTarget { target })
            .expect("declaring a distinct legal target must be accepted");
    }
}

/// Answer each remaining payment prompt with its first `count` offered cards.
fn pay_remaining_cost_prompts(runner: &mut GameRunner) {
    for _ in 0..8 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::PayCost { choices, count, .. } => GameAction::SelectCards {
                cards: choices.into_iter().take(count).collect(),
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            _ => return,
        };
        runner
            .act(action)
            .expect("paying an offered selection must be accepted");
    }
}

/// The sorted `SelectCards` selections in `actions`.
fn card_selections(actions: impl IntoIterator<Item = GameAction>) -> Vec<Vec<ObjectId>> {
    actions
        .into_iter()
        .filter_map(|action| match action {
            GameAction::SelectCards { mut cards } => {
                cards.sort_unstable();
                Some(cards)
            }
            _ => None,
        })
        .collect()
}

/// The selections the legal-action list and the AI decision contract offer.
fn offered_card_selections(runner: &GameRunner) -> (Vec<Vec<ObjectId>>, Vec<Vec<ObjectId>>) {
    let contract = engine::ai_support::build_decision_context(runner.state())
        .candidates
        .into_iter()
        .map(|candidate| candidate.action);
    (
        card_selections(legal_actions(runner.state())),
        card_selections(contract),
    )
}

/// CR 702.34a + CR 107.3a + CR 601.2h: flashed-back Summons of Saruman owes
/// "Exile X cards from your graveyard" once. With one Swamp in the graveyard,
/// X=1 is announceable and exiles it.
#[test]
fn flashback_summons_of_saruman_counts_its_exile_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_graveyard(P0, "Summons of Saruman", false)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X, ManaCostShard::Blue, ManaCostShard::Red],
        })
        .from_oracle_text_with_keywords(&["Flashback"], SUMMONS_OF_SARUMAN)
        .id();
    let swamp = scenario.add_land_to_graveyard(P0, "Swamp").id();
    for i in 0..3 {
        scenario.add_card_to_library_top(P0, &format!("Library Card {i}"));
    }
    scenario.with_mana_pool(
        P0,
        mana(&[
            (ManaType::Blue, 1),
            (ManaType::Red, 1),
            (ManaType::Colorless, 3),
        ]),
    );
    let mut runner = scenario.build();
    start_cast(&mut runner, spell);
    assert_eq!(announced_x_max(&runner), 1, "one Swamp pays X=1");
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("announcing X=1 must be accepted");
    assert_eq!(pay_graveyard_exile_prompts(&mut runner), vec![vec![swamp]]);
    assert_cast_committed(&runner, spell);
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Exile);
}

/// CR 702.81a + CR 107.3a + CR 601.2h: retraced Nostalgic Dreams announces X
/// before its targets, and retrace's land discard needs the hand's only land,
/// so X is capped at the two other cards.
#[test]
fn retraced_nostalgic_dreams_caps_x_at_the_cards_retrace_leaves() {
    let (mut runner, spell, _, _) = retraced_nostalgic_dreams_board(3, 2);
    assert!(offers_cast(&runner, spell), "X=2 or less is payable");
    start_cast(&mut runner, spell);
    assert_eq!(announced_x_max(&runner), 2, "retrace keeps the Swamp");
}

/// CR 601.2h + CR 702.81a: at X=2, discarding the Swamp for X would leave
/// retrace's land discard unpayable, so that selection is refused and is not
/// offered; the two Counterspells are, and retrace then discards the Swamp.
#[test]
fn retraced_nostalgic_dreams_refuses_discarding_the_land_retrace_needs() {
    let (mut runner, spell, swamp, spells) = retraced_nostalgic_dreams_board(3, 2);
    start_cast(&mut runner, spell);
    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("announcing X=2 must be accepted");
    declare_distinct_targets(&mut runner);
    let prompt = runner.state().waiting_for.clone();
    assert!(
        matches!(
            prompt,
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                count: 2,
                ..
            }
        ),
        "expected the discard-X prompt, got {prompt:?}"
    );
    let mut counterspells = spells.clone();
    counterspells.sort_unstable();
    assert_eq!(
        offered_card_selections(&runner),
        (vec![counterspells.clone()], vec![counterspells])
    );
    assert!(matches!(
        runner.act(GameAction::SelectCards {
            cards: vec![swamp, spells[0]],
        }),
        Err(engine::game::engine::EngineError::ActionNotAllowed(_))
    ));
    assert_eq!(runner.state().waiting_for, prompt);
    runner
        .act(GameAction::SelectCards {
            cards: spells.clone(),
        })
        .expect("discarding the two Counterspells must be accepted");
    pay_remaining_cost_prompts(&mut runner);
    assert_cast_committed(&runner, spell);
    for card in spells.iter().chain([&swamp]) {
        assert_eq!(runner.state().objects[card].zone, Zone::Graveyard);
    }
}

/// CR 601.2h + CR 702.81a: with the Swamp first among ten hand cards at X=4,
/// every capped selection the enumeration would build first contains it; the
/// offered selections are still non-empty, all spare the Swamp, and the AI's
/// first one commits the cast.
#[test]
fn retraced_nostalgic_dreams_offers_ai_discards_that_spare_the_land() {
    let (mut runner, spell, swamp, _) = retraced_nostalgic_dreams_board(4, 9);
    start_cast(&mut runner, spell);
    runner
        .act(GameAction::ChooseX { value: 4 })
        .expect("announcing X=4 must be accepted");
    declare_distinct_targets(&mut runner);
    let (legal, contract) = offered_card_selections(&runner);
    assert!(!legal.is_empty() && !contract.is_empty());
    assert!(
        legal.iter().chain(&contract).all(|s| !s.contains(&swamp)),
        "no offered selection may discard the Swamp retrace needs"
    );
    runner
        .act(GameAction::SelectCards {
            cards: contract[0].clone(),
        })
        .expect("the AI's offered selection must be accepted");
    pay_remaining_cost_prompts(&mut runner);
    assert_cast_committed(&runner, spell);
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Graveyard);
}

/// CR 601.2h + CR 702.81a: at X=12 with the Swamp first among thirteen hand
/// cards, the only legal discard is the twelve Rat Colonies (retrace needs the
/// Swamp); the legal actions and the AI decision contract both offer exactly
/// it, and it commits the cast.
#[test]
fn retraced_nostalgic_dreams_offers_twelve_rats_behind_the_swamp() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = real_card(&mut scenario, P0, "Nostalgic Dreams", Zone::Graveyard);
    for _ in 0..12 {
        real_card(&mut scenario, P0, "Forest", Zone::Graveyard);
    }
    let swamp = real_card(&mut scenario, P0, "Swamp", Zone::Hand);
    let rats: Vec<ObjectId> = (0..12)
        .map(|_| real_card(&mut scenario, P0, "Rat Colony", Zone::Hand))
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Green, 2)]));
    let mut runner = build_with_wrenn_and_six_emblem(scenario);
    start_cast(&mut runner, spell);
    runner
        .act(GameAction::ChooseX { value: 12 })
        .expect("announcing X=12 must be accepted");
    declare_distinct_targets(&mut runner);
    match &runner.state().waiting_for {
        WaitingFor::PayCost {
            kind: PayCostKind::Discard,
            count: 12,
            choices,
            ..
        } => assert!(
            choices.len() == 13 && choices[0] == swamp,
            "the Swamp leads the thirteen choices: {choices:?}"
        ),
        other => panic!("expected the discard-X prompt, got {other:?}"),
    }
    let mut sorted_rats = rats.clone();
    sorted_rats.sort_unstable();
    let (legal, contract) = offered_card_selections(&runner);
    assert_eq!(
        (legal, contract.clone()),
        (vec![sorted_rats.clone()], vec![sorted_rats])
    );
    runner
        .act(GameAction::SelectCards {
            cards: contract[0].clone(),
        })
        .expect("the AI's offered selection must be accepted");
    pay_remaining_cost_prompts(&mut runner);
    assert_cast_committed(&runner, spell);
    for card in rats.iter().chain([&swamp]) {
        assert_eq!(runner.state().objects[card].zone, Zone::Graveyard);
    }
}

/// CR 702.81a + CR 601.2h: retraced Devastating Dreams announces X up to the
/// two non-land cards; at X=1 retrace's chosen land discard is paid before the
/// random discard, which takes one of the two Counterspells.
#[test]
fn retraced_devastating_dreams_discards_x_at_random_beside_retrace() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_graveyard(P0, "Devastating Dreams", false)
        .from_oracle_text(DEVASTATING_DREAMS)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
        })
        .id();
    let swamp = scenario.add_land_to_hand(P0, "Swamp").id();
    let spells = [
        counterspell_in_hand(&mut scenario),
        counterspell_in_hand(&mut scenario),
    ];
    scenario.with_mana_pool(P0, mana(&[(ManaType::Red, 2)]));
    let mut runner = build_with_wrenn_and_six_emblem(scenario);
    assert!(offers_cast(&runner, spell), "X=0 to 2 is payable");
    start_cast(&mut runner, spell);
    assert_eq!(announced_x_max(&runner), 2, "retrace keeps the Swamp");
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("announcing X=1 must be accepted");
    pay_remaining_cost_prompts(&mut runner);
    assert_cast_committed(&runner, spell);
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Graveyard);
    let discarded = spells
        .iter()
        .filter(|id| runner.state().objects[id].zone == Zone::Graveyard)
        .count();
    assert_eq!(discarded, 1, "X=1 discards one Counterspell at random");
}

/// Underworld Breach, Gorex and a Diregraf Ghoul beside `swamps` Swamps in
/// P0's graveyard, with `{6}{B}{B}` floating.
fn escaped_gorex_board(swamps: usize) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let gorex = scenario
        .add_creature_to_graveyard(P0, "Gorex, the Tombshell", 4, 4)
        .from_oracle_text_with_keywords(&["Deathtouch"], GOREX_THE_TOMBSHELL)
        .with_mana_cost(ManaCost::Cost {
            generic: 6,
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        })
        .id();
    let ghoul = scenario
        .add_creature_to_graveyard(P0, "Diregraf Ghoul", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let swamps = (0..swamps)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2), (ManaType::Colorless, 6)]));
    (scenario.build(), gorex, ghoul, swamps)
}

/// Start escaping Gorex and pay its optional exile, returning that prompt's
/// choices and count.
fn gorex_exile_prompt(runner: &mut GameRunner, gorex: ObjectId) -> (Vec<ObjectId>, usize) {
    start_cast(runner, gorex);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("paying Gorex's optional exile must be accepted");
    match runner.state().waiting_for.clone() {
        WaitingFor::PayCost {
            kind: PayCostKind::ExileFromZone { .. },
            choices,
            count,
            ..
        } => (choices, count),
        other => panic!("expected Gorex's exile prompt, got {other:?}"),
    }
}

/// CR 702.138a + CR 601.2h: escaping Gorex with the Ghoul and two Swamps, escape
/// needs all three cards, so Gorex's "exile any number" offers none of them.
#[test]
fn escaped_gorex_offers_no_creature_card_escape_needs() {
    let (mut runner, gorex, ghoul, swamps) = escaped_gorex_board(2);
    assert_eq!(gorex_exile_prompt(&mut runner, gorex), (vec![], 0));
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("exiling no card for Gorex must be accepted");
    let selections = pay_graveyard_exile_prompts(&mut runner);
    assert_eq!(selections.iter().map(Vec::len).collect::<Vec<_>>(), [3]);
    assert_cast_committed(&runner, gorex);
    for card in swamps.iter().chain([&ghoul]) {
        assert_eq!(runner.state().objects[card].zone, Zone::Exile);
    }
}

/// CR 702.138a + CR 601.2h: with a third Swamp the Ghoul is spare: Gorex exiles
/// it for {2} off, escape exiles the three Swamps, and two mana is left.
#[test]
fn escaped_gorex_exiles_a_spare_creature_card_for_its_discount() {
    let (mut runner, gorex, ghoul, mut swamps) = escaped_gorex_board(3);
    assert_eq!(gorex_exile_prompt(&mut runner, gorex), (vec![ghoul], 1));
    runner
        .act(GameAction::SelectCards { cards: vec![ghoul] })
        .expect("exiling the Ghoul for Gorex must be accepted");
    let WaitingFor::PayCost {
        mut choices, count, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected escape's exile prompt");
    };
    choices.sort_unstable();
    swamps.sort_unstable();
    assert_eq!((choices, count), (swamps.clone(), 3));
    runner
        .act(GameAction::SelectCards {
            cards: swamps.clone(),
        })
        .expect("exiling the three Swamps for escape must be accepted");
    assert_cast_committed(&runner, gorex);
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);
    for card in swamps.iter().chain([&ghoul]) {
        assert_eq!(runner.state().objects[card].zone, Zone::Exile);
    }
}

/// CR 701.20b + CR 702.81a: revealing a card leaves it in hand, so retraced
/// Living Destiny may reveal Dryad Arbor, which retrace then discards.
#[test]
fn retraced_living_destiny_reveals_the_land_retrace_then_discards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_graveyard(P0, "Living Destiny", true)
        .from_oracle_text(LIVING_DESTINY)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let arbor = scenario
        .add_land_to_hand(P0, "Dryad Arbor")
        .as_creature()
        .id();
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Green, 1), (ManaType::Colorless, 3)]));
    let mut runner = build_with_wrenn_and_six_emblem(scenario);
    start_cast(&mut runner, spell);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::Reveal { .. },
                ..
            }
        ),
        "expected the reveal prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![arbor] })
        .expect("revealing Dryad Arbor must be accepted");
    pay_remaining_cost_prompts(&mut runner);
    assert_cast_committed(&runner, spell);
    assert_eq!(runner.state().objects[&arbor].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
}

/// Verbatim Oracle text (Scryfall, `{G}` Sorcery).
const ANALYZE_THE_POLLEN: &str = "As an additional cost to cast this spell, you may collect evidence 8. (Exile cards with total mana value 8 or greater from your graveyard.)\nSearch your library for a basic land card. If evidence was collected, instead search your library for a creature or land card. Reveal that card, put it into your hand, then shuffle.";

/// Verbatim Oracle text (Scryfall, `{2}{B}` Instant).
const CORPSE_LUNGE: &str = "As an additional cost to cast this spell, exile a creature card from your graveyard.\nCorpse Lunge deals damage equal to the exiled card's power to target creature.";

/// Verbatim Oracle text (Scryfall, `{5}{U}{U}` 6/6 Creature — Human Detective).
const CONSPIRACY_UNRAVELER: &str = "Flying\nYou may collect evidence 10 rather than pay the mana cost for spells you cast. (To collect evidence 10, exile cards with total mana value 10 or greater from your graveyard.)";

/// Verbatim Oracle text (Scryfall, `{7}{U}{U}` Sorcery).
const EXPROPRIATE: &str = "Council's dilemma — Starting with you, each player votes for time or money. For each time vote, take an extra turn after this one. For each money vote, choose a permanent owned by the voter and gain control of it. Exile Expropriate.";

/// Verbatim Oracle text (Scryfall, `{1}{U}{U}` 5/6 Creature — Zombie Horror).
const SKAAB_RUINATOR: &str = "As an additional cost to cast this spell, exile three creature cards from your graveyard.\nFlying\nYou may cast this card from your graveyard.";

struct PollenBoard {
    runner: GameRunner,
    pollen: ObjectId,
    griselbrand: ObjectId,
    swamps: Vec<ObjectId>,
    bears: ObjectId,
}

/// Underworld Breach, and in P0's graveyard Analyze the Pollen, then
/// `swamps_before` Swamps, Griselbrand and `swamps_after` Swamps, Forest and
/// Grizzly Bears in the library, with `{G}` floating.
fn pollen_board(swamps_before: usize, swamps_after: usize) -> PollenBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        });
    let pollen = scenario
        .add_spell_to_graveyard(P0, "Analyze the Pollen", false)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Green],
        })
        .with_color(vec![ManaColor::Green])
        .from_oracle_text(ANALYZE_THE_POLLEN)
        .id();
    let mut swamps: Vec<ObjectId> = (0..swamps_before)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    let griselbrand = real_card(&mut scenario, P0, "Griselbrand", Zone::Graveyard);
    swamps.extend((0..swamps_after).map(|i| {
        scenario
            .add_land_to_graveyard(P0, &format!("Swamp b{i}"))
            .id()
    }));
    // `add_real_card` appends to the library bottom, so Bears goes first to stay on top.
    let bears = real_card(&mut scenario, P0, "Grizzly Bears", Zone::Library);
    real_card(&mut scenario, P0, "Forest", Zone::Library);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Green, 1)]));
    PollenBoard {
        runner: scenario.build(),
        pollen,
        griselbrand,
        swamps,
        bears,
    }
}

fn is_optional_evidence(cost: &AdditionalCost) -> bool {
    matches!(
        cost,
        AdditionalCost::Optional {
            cost: AbilityCost::CollectEvidence { amount: 8 },
            ..
        }
    )
}

/// Escapes Analyze the Pollen, accepts the offered collect evidence 8 and
/// returns the evidence prompt.
fn pollen_evidence_prompt(board: &mut PollenBoard) -> WaitingFor {
    start_cast(&mut board.runner, board.pollen);
    match board.runner.state().waiting_for.clone() {
        WaitingFor::OptionalCostChoice { cost, .. } if is_optional_evidence(&cost) => {}
        other => panic!("CR 701.59a: escape must leave collect evidence 8 offered, got {other:?}"),
    }
    board
        .runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("collecting evidence must be accepted");
    let prompt = board.runner.state().waiting_for.clone();
    assert!(
        matches!(prompt, WaitingFor::CollectEvidenceChoice { .. }),
        "expected the evidence prompt, got {prompt:?}"
    );
    prompt
}

/// Collects evidence with Griselbrand alone, pays escape with three Swamps and
/// checks the cast committed with all four cards exiled.
fn finish_pollen_with_griselbrand(board: &mut PollenBoard) {
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.griselbrand],
        })
        .expect("Griselbrand alone must pay collect evidence 8");
    let WaitingFor::PayCost {
        kind: PayCostKind::ExileFromZone { .. },
        choices,
        count: 3,
        ..
    } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected escape's three-card exile prompt, got {:?}",
            board.runner.state().waiting_for
        );
    };
    let escape: Vec<ObjectId> = choices
        .into_iter()
        .filter(|id| board.swamps.contains(id))
        .take(3)
        .collect();
    board
        .runner
        .act(GameAction::SelectCards {
            cards: escape.clone(),
        })
        .expect("three Swamps must pay escape");
    assert_cast_committed(&board.runner, board.pollen);
    for id in escape.into_iter().chain([board.griselbrand]) {
        assert_eq!(board.runner.state().objects[&id].zone, Zone::Exile);
    }
}

/// CR 118.10 + CR 701.59a + CR 702.138a: escaping Analyze the Pollen through
/// Underworld Breach with Griselbrand and three Swamps in the graveyard
/// offers collect evidence 8: Griselbrand pays it and the Swamps pay escape,
/// and the evidence branch's search finds Grizzly Bears.
#[test]
fn escaped_analyze_the_pollen_collects_evidence_beside_escape() {
    let mut board = pollen_board(0, 3);
    let WaitingFor::CollectEvidenceChoice { cards, .. } = pollen_evidence_prompt(&mut board) else {
        unreachable!()
    };
    assert!(
        cards.contains(&board.griselbrand),
        "evidence choices {cards:?}"
    );
    finish_pollen_with_griselbrand(&mut board);
    let mut searched = false;
    for _ in 0..10 {
        let action = match board.runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if board.runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::SearchChoice { cards, .. } => {
                assert!(
                    cards.contains(&board.bears),
                    "the evidence branch searches for a creature card, got {cards:?}"
                );
                searched = true;
                GameAction::SelectCards {
                    cards: vec![board.bears],
                }
            }
            other => panic!("unexpected prompt while resolving {other:?}"),
        };
        board
            .runner
            .act(action)
            .expect("each answer must be accepted");
    }
    assert!(searched, "the search prompt must be reached");
    assert_eq!(board.runner.state().objects[&board.bears].zone, Zone::Hand);
}

/// CR 701.59a: with only two Swamps beside Griselbrand, escape needs all three
/// other cards, so collect evidence is never offered and escape takes them.
#[test]
fn escaped_analyze_the_pollen_offers_no_evidence_escape_needs() {
    let PollenBoard {
        mut runner,
        pollen,
        griselbrand,
        swamps,
        ..
    } = pollen_board(0, 2);
    start_cast(&mut runner, pollen);
    let mut evidence_offered = false;
    let mut escape_paid = false;
    for _ in 0..8 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::OptionalCostChoice { cost, .. } => {
                evidence_offered |= is_optional_evidence(&cost);
                GameAction::DecideOptionalCost { index: 1 }
            }
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone { .. },
                count: 3,
                choices,
                ..
            } => {
                escape_paid = true;
                GameAction::SelectCards { cards: choices }
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("each answer must be accepted");
    }
    assert!(!evidence_offered, "collect evidence must not be offered");
    assert!(
        escape_paid,
        "escape's three-card exile prompt must be reached"
    );
    assert_cast_committed(&runner, pollen);
    for id in swamps.into_iter().chain([griselbrand]) {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
}

/// CR 601.2h + CR 701.59a: at the evidence prompt, a selection that takes a
/// Swamp escape needs is neither offered nor accepted; Griselbrand alone is.
#[test]
fn escaped_analyze_the_pollen_refuses_evidence_that_strands_escape() {
    let mut board = pollen_board(0, 3);
    let prompt = pollen_evidence_prompt(&mut board);
    let griselbrand = board.griselbrand;
    assert_eq!(
        offered_card_selections(&board.runner),
        (vec![vec![griselbrand]], vec![vec![griselbrand]])
    );
    let refused = board.runner.act(GameAction::SelectCards {
        cards: vec![griselbrand, board.swamps[0]],
    });
    assert!(
        matches!(
            refused,
            Err(engine::game::engine::EngineError::ActionNotAllowed(_))
        ),
        "the stranding selection must be refused, got {:?}",
        refused.map(|_| ())
    );
    assert_eq!(board.runner.state().waiting_for, prompt);
    finish_pollen_with_griselbrand(&mut board);
}

/// CR 601.2h + CR 701.59a: with thirteen Swamps ahead of Griselbrand in the
/// graveyard, Griselbrand alone is still offered at the evidence prompt.
#[test]
fn escaped_analyze_the_pollen_offers_griselbrand_behind_thirteen_swamps() {
    let mut board = pollen_board(13, 0);
    pollen_evidence_prompt(&mut board);
    let griselbrand = board.griselbrand;
    assert_eq!(
        offered_card_selections(&board.runner),
        (vec![vec![griselbrand]], vec![vec![griselbrand]])
    );
    finish_pollen_with_griselbrand(&mut board);
}

/// Two competing exile replacements on P1's side, so each card a cost exiles
/// asks for a replacement choice.
fn add_competing_exile_replacements(scenario: &mut GameScenario) {
    // No printed pair produces two competing CR 616.1 replacements on a
    // Graveyard -> Exile cost move (nearest printed competing pair: two Rest in
    // Peace on a Battlefield -> Graveyard cost move, exercised in
    // `feed_the_cycle_forage_publishes_after_replacement_choices`).
    for (name, tap_state) in [
        ("Synthetic Exile Tap", TapStateChange::Tap),
        ("Synthetic Exile Untap", TapStateChange::Untap),
    ] {
        scenario
            .add_creature(P1, name, 0, 1)
            .as_enchantment()
            .with_replacement_definition(zone_tap_state_replacement(
                Zone::Exile,
                tap_state,
                "If a card would be exiled, modify that event.",
            ));
    }
}

/// Answers `spell`'s exile prompts, the one-card printed prompt with `printed`
/// and escape's three-card prompt with `escape`, and each replacement choice;
/// returns the prompt counts and the number of replacement choices.
fn pay_printed_then_escape_exile(
    runner: &mut GameRunner,
    target: ObjectId,
    printed: ObjectId,
    escape: &[ObjectId],
) -> (Vec<usize>, usize) {
    let mut prompts = Vec::new();
    let mut replacements = 0;
    for _ in 0..16 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone { .. },
                count,
                ..
            } => {
                prompts.push(count);
                let cards = if count == 1 {
                    vec![printed]
                } else {
                    escape.to_vec()
                };
                GameAction::SelectCards { cards }
            }
            WaitingFor::ReplacementChoice { .. } => {
                replacements += 1;
                GameAction::ChooseReplacement { index: 0 }
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("each answer must be accepted");
    }
    (prompts, replacements)
}

/// CR 400.7j + CR 608.2k: the committed `spell`'s singular cost reference names
/// `card` as its printed payment left it in exile.
fn assert_printed_reference_in_exile(runner: &GameRunner, spell: ObjectId, card: ObjectId) {
    let state = runner.state();
    let snapshot = state
        .stack
        .iter()
        .filter(|entry| entry.source_id == spell)
        .find_map(|entry| entry.ability()?.cost_paid_object.as_ref())
        .expect("the committed spell carries its cost reference");
    assert_eq!(state.objects[&card].zone, Zone::Exile);
    assert_eq!(
        (
            snapshot.object_id,
            snapshot.cost_origin,
            snapshot.live_object_id(state)
        ),
        (card, AdditionalCostOrigin::Printed, Some(card))
    );
}

/// Corpse Lunge with Craw Wurm, Grizzly Bears and two Swamps in P0's graveyard
/// and Colossal Dreadmaw on P1's battlefield; escaped through Underworld Breach
/// when `escape`, else cast from hand. The printed exile takes `printed`, escape
/// the other creature and the Swamps; competing exile replacements pause each
/// exile when `pause`. Checks the committed spell's reference names `printed`
/// in exile, and returns Dreadmaw's damage and zone.
fn corpse_lunge_at_dreadmaw(escape: bool, printed_takes_wurm: bool, pause: bool) -> (u32, Zone) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if pause {
        add_competing_exile_replacements(&mut scenario);
    }
    if escape {
        scenario
            .add_enchantment_from_oracle(P0, "Underworld Breach", UNDERWORLD_BREACH)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Red],
            });
    }
    let dreadmaw = scenario.add_creature(P1, "Colossal Dreadmaw", 6, 6).id();
    let lunge_cost = ManaCost::Cost {
        generic: 2,
        shards: vec![ManaCostShard::Black],
    };
    let lunge = if escape {
        scenario
            .add_spell_to_graveyard(P0, "Corpse Lunge", true)
            .with_mana_cost(lunge_cost)
            .with_color(vec![ManaColor::Black])
            .from_oracle_text(CORPSE_LUNGE)
            .id()
    } else {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Corpse Lunge", true, CORPSE_LUNGE)
            .with_mana_cost(lunge_cost)
            .with_color(vec![ManaColor::Black])
            .id()
    };
    let wurm = scenario
        .add_creature_to_graveyard(P0, "Craw Wurm", 6, 4)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        })
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let swamps: Vec<ObjectId> = (0..2)
        .map(|i| {
            scenario
                .add_land_to_graveyard(P0, &format!("Swamp {i}"))
                .id()
        })
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 3)]));
    let mut runner = scenario.build();
    let (printed, other) = if printed_takes_wurm {
        (wurm, bears)
    } else {
        (bears, wurm)
    };
    start_cast(&mut runner, lunge);
    let escape_cards: Vec<ObjectId> = std::iter::once(other).chain(swamps).collect();
    let (prompts, replacements) =
        pay_printed_then_escape_exile(&mut runner, dreadmaw, printed, &escape_cards);
    let expected_prompts = if escape { vec![1, 3] } else { vec![1] };
    assert_eq!(prompts, expected_prompts, "printed exile, then escape's");
    assert_eq!(
        replacements > 0,
        pause,
        "replacement choices {replacements}"
    );
    assert_cast_committed(&runner, lunge);
    assert_printed_reference_in_exile(&runner, lunge, printed);
    drain_stack_with_replacements(&mut runner);
    let dreadmaw = &runner.state().objects[&dreadmaw];
    (dreadmaw.damage_marked(Reader::Outside), dreadmaw.zone)
}

/// CR 608.2k: escaped Corpse Lunge deals damage equal to the power of the card
/// its printed cost exiled (Craw Wurm), not escape's creature card, exactly as
/// the hand cast does.
#[test]
fn escaped_corpse_lunge_reads_the_printed_exile_craw_wurm() {
    assert_eq!(
        corpse_lunge_at_dreadmaw(false, true, false).1,
        Zone::Graveyard
    );
    assert_eq!(
        corpse_lunge_at_dreadmaw(true, true, false).1,
        Zone::Graveyard
    );
}

/// CR 608.2k: with Grizzly Bears exiled for the printed cost and Craw Wurm for
/// escape, escaped Corpse Lunge deals 2 damage, also when replacement choices
/// pause the exile (CR 616.1).
#[test]
fn escaped_corpse_lunge_reads_the_printed_exile_grizzly_bears() {
    for pause in [false, true] {
        assert_eq!(
            corpse_lunge_at_dreadmaw(true, false, pause),
            (2, Zone::Battlefield),
            "pause {pause}"
        );
    }
}

/// Escaped Corpse Explosion through Underworld Breach, with Colossal Dreadmaw
/// exiled for its printed cost, three Swamps for escape and P1's Griselbrand on
/// the battlefield; competing exile replacements pause each exile when `pause`.
/// Checks the committed spell's reference names Dreadmaw in exile, and returns
/// Griselbrand's marked damage.
fn escaped_corpse_explosion_damage(pause: bool) -> u32 {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if pause {
        add_competing_exile_replacements(&mut scenario);
    }
    real_card(&mut scenario, P0, "Underworld Breach", Zone::Battlefield);
    let griselbrand = real_card(&mut scenario, P1, "Griselbrand", Zone::Battlefield);
    let explosion = real_card(&mut scenario, P0, "Corpse Explosion", Zone::Graveyard);
    let dreadmaw = real_card(&mut scenario, P0, "Colossal Dreadmaw", Zone::Graveyard);
    let swamps: Vec<ObjectId> = (0..3)
        .map(|_| real_card(&mut scenario, P0, "Swamp", Zone::Graveyard))
        .collect();
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, 2), (ManaType::Red, 2)]));
    let mut runner = scenario.build();
    start_cast(&mut runner, explosion);
    let (prompts, replacements) =
        pay_printed_then_escape_exile(&mut runner, griselbrand, dreadmaw, &swamps);
    assert_eq!(prompts, vec![1, 3], "printed exile, then escape's");
    assert_eq!(
        replacements > 0,
        pause,
        "replacement choices {replacements}"
    );
    assert_cast_committed(&runner, explosion);
    assert_printed_reference_in_exile(&runner, explosion, dreadmaw);
    drain_stack_with_replacements(&mut runner);
    runner.state().objects[&griselbrand].damage_marked(Reader::Outside)
}

/// CR 608.2k + CR 400.7j: escaped Corpse Explosion deals damage equal to the
/// power of the card its printed cost exiled (Colossal Dreadmaw, 6), not
/// escape's cards, also when replacement choices pause the exile (CR 616.1),
/// and its reference names Dreadmaw in exile right after payment.
#[test]
fn escaped_corpse_explosion_deals_the_printed_exile_power() {
    for pause in [false, true] {
        assert_eq!(escaped_corpse_explosion_damage(pause), 6, "pause {pause}");
    }
}

/// CR 400.2 + CR 402.3: after Gitaxian Probe shows P1 both blue cards,
/// only P0 sees their identities in the pitch prompt. Neither the mana
/// window nor the pitch prompt adds a reference for P1 or a spectator,
/// and cancellation preserves P1's prior knowledge.
#[test]
fn known_pitched_card_selection_stays_private_until_commit() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P1, "Trinisphere", Zone::Battlefield);
    let probe = real_card(&mut scenario, P1, "Gitaxian Probe", Zone::Hand);
    let bolt = real_card(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let force = real_card(&mut scenario, P0, "Force of Will", Zone::Hand);
    let counterspell = real_card(&mut scenario, P0, "Counterspell", Zone::Hand);
    let brainstorm = real_card(&mut scenario, P0, "Brainstorm", Zone::Hand);
    let islands = [(); 3].map(|_| real_card(&mut scenario, P0, "Island", Zone::Battlefield));
    real_card(&mut scenario, P1, "Island", Zone::Library);
    scenario.with_mana_pool(P1, mana(&[(ManaType::Blue, 4), (ManaType::Red, 3)]));
    let mut runner = scenario.build();
    // Gitaxian Probe is a sorcery, so P1 casts it on its own turn.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    start_cast(&mut runner, probe);
    for _ in 0..4 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            },
            WaitingFor::PhyrexianPayment { .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana],
            },
            other => panic!("unexpected prompt while casting Gitaxian Probe: {other:?}"),
        };
        runner
            .act(action)
            .expect("casting Gitaxian Probe must be accepted");
    }
    while runner.state().objects[&probe].zone == Zone::Stack {
        runner
            .act(GameAction::PassPriority)
            .expect("Gitaxian Probe resolves");
    }
    let names_both = |runner: &GameRunner| {
        let view = filter_state_for_viewer(runner.state(), P1);
        (
            view.objects[&counterspell].name.clone(),
            view.objects[&brainstorm].name.clone(),
        )
    };
    let known = ("Counterspell".to_string(), "Brainstorm".to_string());
    assert_eq!(
        names_both(&runner),
        known,
        "Gitaxian Probe showed P1 both cards"
    );
    if runner.state().waiting_for == (WaitingFor::Priority { player: P0 }) {
        runner.act(GameAction::PassPriority).expect("P0 passes");
    }
    start_cast(&mut runner, bolt);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("Bolt targets P0");
    runner.act(GameAction::PassPriority).expect("P1 passes");

    let paths_of = |state: &engine::types::game_state::GameState, card: ObjectId| {
        let mut value = serde_json::to_value(state).expect("serialize projection");
        let root = value.as_object_mut().expect("state is an object");
        root.remove("format_config");
        root.remove("next_pip_id");
        let mut paths = Vec::new();
        find_json_paths_with_object_id(&value, card, "$", &mut paths);
        paths.into_iter().collect::<std::collections::BTreeSet<_>>()
    };
    let cards = [counterspell, brainstorm];
    let baselines = [
        filter_state_for_viewer(runner.state(), P1),
        filter_state_for_unseated_viewer(runner.state()),
    ]
    .map(|view| cards.map(|id| paths_of(&view, id)));
    let assert_private = |runner: &GameRunner, events: &[GameEvent]| {
        let views = [
            filter_state_for_viewer(runner.state(), P1),
            filter_state_for_unseated_viewer(runner.state()),
        ];
        for (label, viewer, view, before) in [
            ("opponent", P1, &views[0], &baselines[0]),
            ("spectator", PlayerId(u8::MAX), &views[1], &baselines[1]),
        ] {
            let public_events =
                serde_json::to_value(filter_events_for_viewer(events, runner.state(), viewer))
                    .expect("serialize filtered events");
            for (id, baseline) in cards.into_iter().zip(before) {
                let added: Vec<_> = paths_of(view, id).difference(baseline).cloned().collect();
                assert!(added.is_empty(), "{label}: {id:?} leaked at {added:?}");
                assert!(
                    !json_contains_object_id(&public_events, id),
                    "{label}: events name {id:?}: {public_events}"
                );
            }
        }
        assert_eq!(names_both(runner), known, "P1 still knows both cards");
    };

    let (waiting, selection_events) =
        start_manual_force_pitch(&mut runner, force, bolt, counterspell);
    assert!(
        matches!(waiting, WaitingFor::ManaPayment { player: P0, .. }),
        "Trinisphere's {{3}} must open the mana window, got {waiting:?}"
    );
    let own = runner
        .state()
        .pending_cast
        .as_deref()
        .expect("pending pitch");
    assert!(own.unpaid_spell_costs.iter().any(|leg| matches!(
        leg.cost,
        AbilityCost::Exile {
            zone: Some(Zone::Hand),
            count: 1,
            ..
        }
    )));
    assert!(own.ability.cost_paid_object.is_none() && own.ability.cost_paid_objects.is_empty());
    assert_private(&runner, &selection_events);

    for source_id in islands {
        runner
            .act(GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("tap Island for Trinisphere");
    }
    let payment = runner
        .act(GameAction::PassPriority)
        .expect("pay Trinisphere's three mana");
    for (label, view, expected) in [
        ("caster", filter_state_for_viewer(runner.state(), P0), cards),
        (
            "opponent",
            filter_state_for_viewer(runner.state(), P1),
            [ObjectId(0); 2],
        ),
        (
            "spectator",
            filter_state_for_unseated_viewer(runner.state()),
            [ObjectId(0); 2],
        ),
    ] {
        let WaitingFor::PayCost {
            player: P0,
            kind:
                PayCostKind::ExileFromZone {
                    zone: ExileCostSourceZone::Hand,
                },
            choices,
            count: 1,
            min_count: 1,
            ..
        } = view.waiting_for
        else {
            panic!("{label}: expected a one-card pitch prompt")
        };
        assert_eq!(choices, expected, "{label}: pitch candidates");
    }
    assert_private(&runner, &payment.events);

    let cancel = runner
        .act(GameAction::CancelCast)
        .expect("cancelling Force of Will must succeed");
    assert_private(&runner, &cancel.events);
}

/// Casts `spell`, choosing Conspiracy Unraveler's collect evidence 10
/// alternative, and stops at the evidence prompt.
fn cast_with_unraveler_evidence(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: Option<ObjectId>,
) {
    start_cast(runner, spell);
    for _ in 0..4 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::CollectEvidenceChoice {
                minimum_mana_value: 10,
                ..
            } => return,
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: target.map(TargetRef::Object),
            },
            WaitingFor::OptionalCostChoice {
                cost: AdditionalCost::Choice(branches),
                ..
            } => GameAction::DecideOptionalCost {
                index: branches
                    .iter()
                    .position(|branch| {
                        matches!(branch, AbilityCost::CollectEvidence { amount: 10 })
                    })
                    .expect("the Unraveler's alternative must be offered"),
            },
            other => panic!("unexpected prompt before the evidence prompt: {other:?}"),
        };
        runner.act(action).expect("each answer must be accepted");
    }
    panic!(
        "expected the collect evidence 10 prompt, got {:?}",
        runner.state().waiting_for
    );
}

fn add_unraveler(scenario: &mut GameScenario) {
    scenario
        .add_creature_from_oracle(P0, "Conspiracy Unraveler", 6, 6, CONSPIRACY_UNRAVELER)
        .with_mana_cost(ManaCost::Cost {
            generic: 5,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        });
}

fn ulamogs_crusher_in_graveyard(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario
        .add_creature_to_graveyard(P0, name, 8, 8)
        .with_mana_cost(ManaCost::Cost {
            generic: 8,
            shards: vec![],
        })
        .id()
}

/// CR 118.3 + CR 601.2h + CR 701.59a: Conspiracy Unraveler's evidence 10 beside
/// Corpse Lunge's creature exile. With Ulamog's Crusher, Expropriate and
/// Counterspell in the graveyard, only Expropriate + Counterspell spares the
/// Crusher the printed cost needs.
#[test]
fn unraveler_evidence_spares_the_creature_corpse_lunge_exiles() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_unraveler(&mut scenario);
    let dreadmaw = scenario.add_creature(P1, "Colossal Dreadmaw", 6, 6).id();
    let lunge = scenario
        .add_spell_to_hand_from_oracle(P0, "Corpse Lunge", true, CORPSE_LUNGE)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black],
        })
        .with_color(vec![ManaColor::Black])
        .id();
    let crusher = ulamogs_crusher_in_graveyard(&mut scenario, "Ulamog's Crusher");
    let expropriate = scenario
        .add_spell_to_graveyard(P0, "Expropriate", false)
        .with_mana_cost(ManaCost::Cost {
            generic: 7,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .from_oracle_text(EXPROPRIATE)
        .id();
    let counterspell = scenario
        .add_spell_to_graveyard(P0, "Counterspell", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .from_oracle_text(COUNTERSPELL)
        .id();
    let mut runner = scenario.build();
    cast_with_unraveler_evidence(&mut runner, lunge, Some(dreadmaw));
    let prompt = runner.state().waiting_for.clone();
    let mut sparing = vec![expropriate, counterspell];
    sparing.sort_unstable();
    assert_eq!(
        offered_card_selections(&runner),
        (vec![sparing.clone()], vec![sparing])
    );
    let refused = runner.act(GameAction::SelectCards {
        cards: vec![crusher, counterspell],
    });
    assert!(
        matches!(
            refused,
            Err(engine::game::engine::EngineError::ActionNotAllowed(_))
        ),
        "the stranding selection must be refused, got {:?}",
        refused.map(|_| ())
    );
    assert_eq!(runner.state().waiting_for, prompt);
    runner
        .act(GameAction::SelectCards {
            cards: vec![expropriate, counterspell],
        })
        .expect("Expropriate + Counterspell must pay collect evidence 10");
    for _ in 0..4 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(dreadmaw)),
            },
            WaitingFor::PayCost { choices, .. } => {
                assert_eq!(
                    choices,
                    vec![crusher],
                    "the printed exile offers the Crusher"
                );
                GameAction::SelectCards { cards: choices }
            }
            _ => break,
        };
        runner.act(action).expect("each answer must be accepted");
    }
    assert_cast_committed(&runner, lunge);
}

/// CR 118.3 + CR 601.2h + CR 701.59a: Conspiracy Unraveler's evidence 10 beside
/// Skaab Ruinator's three creature exiles. The three Ulamog's Crushers lead
/// the graveyard, so the only sparing selection is ten Lightning Bolts, past
/// the enumerator's leading cards.
#[test]
fn unraveler_evidence_offers_ten_bolts_beside_skaab_ruinator() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_unraveler(&mut scenario);
    let ruinator = scenario
        .add_creature_to_hand_from_oracle(P0, "Skaab Ruinator", 5, 6, SKAAB_RUINATOR)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .id();
    let mut crushers: Vec<ObjectId> = (0..3)
        .map(|i| ulamogs_crusher_in_graveyard(&mut scenario, &format!("Ulamog's Crusher {i}")))
        .collect();
    let bolts: Vec<ObjectId> = (0..11)
        .map(|i| {
            scenario
                .add_spell_to_graveyard(P0, &format!("Lightning Bolt {i}"), true)
                .with_mana_cost(ManaCost::Cost {
                    generic: 0,
                    shards: vec![ManaCostShard::Red],
                })
                .from_oracle_text(LIGHTNING_BOLT)
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    cast_with_unraveler_evidence(&mut runner, ruinator, None);
    let mut ten_bolts = bolts[..10].to_vec();
    ten_bolts.sort_unstable();
    assert_eq!(
        offered_card_selections(&runner),
        (vec![ten_bolts.clone()], vec![ten_bolts.clone()])
    );
    runner
        .act(GameAction::SelectCards { cards: ten_bolts })
        .expect("ten Lightning Bolts must pay collect evidence 10");
    let WaitingFor::PayCost {
        mut choices,
        count: 3,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Skaab Ruinator's exile prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    choices.sort_unstable();
    crushers.sort_unstable();
    assert_eq!(choices, crushers);
    runner
        .act(GameAction::SelectCards { cards: choices })
        .expect("the three Crushers must pay Skaab Ruinator's exile");
    assert_cast_committed(&runner, ruinator);
}

/// P0 at `life` with `{C}` floating, Treasonous Ogre and Grizzly Bears, Fling
/// in hand, and P1's Terror of the Peaks. Returns the runner, Fling, the Bears,
/// Terror and the Ogre.
fn fling_at_terror_board(life: i32) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, life);
    let ogre = real_card(&mut scenario, P0, "Treasonous Ogre", Zone::Battlefield);
    let bears = real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let terror = real_card(&mut scenario, P1, "Terror of the Peaks", Zone::Battlefield);
    let fling = real_card(&mut scenario, P0, "Fling", Zone::Hand);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Colorless, 1)]));
    (scenario.build(), fling, bears, terror, ogre)
}

/// CR 601.2f + CR 119.4: Terror of the Peaks's additional 3 life is owed once
/// beside Fling's sacrifice. At 7 life Fling commits after the Ogre's 3 life
/// pays its `{R}`, leaving 1 life, and deals the Bears' 2 to Terror; at 5 life
/// the tax leaves 2, which can't pay the Ogre's 3, so the target is refused.
#[test]
fn fling_at_terror_of_the_peaks_reserves_its_tax_once() {
    let (mut runner, fling, bears, terror, ogre) = fling_at_terror_board(7);
    let pay_life_ability = runner.state().objects[&ogre]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::PayLife { .. })))
        .expect("Treasonous Ogre's \"Pay 3 life: Add {R}.\"");
    manual_cast(&mut runner, fling);
    let mut activated = false;
    for _ in 0..8 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(terror)),
            },
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            } => GameAction::SelectCards { cards: vec![bears] },
            WaitingFor::ManaPayment { .. } if !activated => {
                activated = true;
                GameAction::ActivateAbility {
                    source_id: ogre,
                    ability_index: pay_life_ability,
                    payment_mode: CastPaymentMode::Auto,
                }
            }
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt while casting Fling: {other:?}"),
        };
        runner.act(action).expect("each answer must be accepted");
    }
    assert!(activated, "the mana window must be reached");
    assert_cast_committed(&runner, fling);
    assert_eq!(runner.state().players[0].life, 1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&terror].damage_marked(Reader::Outside),
        2
    );

    let (mut runner, fling, bears, terror, _) = fling_at_terror_board(5);
    manual_cast(&mut runner, fling);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(terror)),
        })
        .expect("the refused declaration returns to priority");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().objects[&fling].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[0].life, 5);
}

/// Maestros Ascendancy and `creatures` Grizzly Bears on P0's battlefield, Fling
/// in P0's graveyard, `{R}{C}` floating. Returns the runner, Fling and the Bears.
fn maestros_fling_board(creatures: usize) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Maestros Ascendancy", Zone::Battlefield);
    let bears = (0..creatures)
        .map(|_| real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield))
        .collect();
    let fling = real_card(&mut scenario, P0, "Fling", Zone::Graveyard);
    scenario.with_mana_pool(P0, mana(&[(ManaType::Red, 1), (ManaType::Colorless, 1)]));
    (scenario.build(), fling, bears)
}

/// CR 601.2f + CR 118.3: Fling cast from the graveyard through Maestros
/// Ascendancy owes its own sacrifice and Maestros's, two obligations: with two
/// Grizzly Bears both are sacrificed and the cast commits, and with one the
/// target declaration is refused.
#[test]
fn maestros_ascendancy_fling_sacrifices_both_creatures() {
    let (mut runner, fling, bears) = maestros_fling_board(2);
    start_cast(&mut runner, fling);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("Fling targets P1");
    let mut sacrifices = 0;
    while let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        count: 1,
        choices,
        ..
    } = runner.state().waiting_for.clone()
    {
        sacrifices += 1;
        runner
            .act(GameAction::SelectCards {
                cards: vec![choices[0]],
            })
            .expect("sacrificing an offered Bear must be accepted");
    }
    assert_eq!(sacrifices, 2, "one sacrifice prompt per obligation");
    assert_cast_committed(&runner, fling);
    for bear in &bears {
        assert_eq!(runner.state().objects[bear].zone, Zone::Graveyard);
    }

    let (mut runner, fling, bears) = maestros_fling_board(1);
    start_cast(&mut runner, fling);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("the refused declaration returns to priority");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().objects[&fling].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bears[0]].zone, Zone::Battlefield);
}

/// P0 at `life` with no mana, Noctis, Prince of Lucis, Defiler of Faith and
/// Grizzly Bears on the battlefield and Dusk Rose Reliquary in the graveyard;
/// P1 controls Grizzly Bears. Returns the runner, the Reliquary and P0's Bears.
fn noctis_reliquary_board(life: i32) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, life);
    real_card(
        &mut scenario,
        P0,
        "Noctis, Prince of Lucis",
        Zone::Battlefield,
    );
    real_card(&mut scenario, P0, "Defiler of Faith", Zone::Battlefield);
    let bears = real_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    real_card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let reliquary = real_card(&mut scenario, P0, "Dusk Rose Reliquary", Zone::Graveyard);
    (scenario.build(), reliquary, bears)
}

/// CR 119.4 + CR 601.2f: Dusk Rose Reliquary cast through Noctis owes 3 life
/// beside its sacrifice, and with no mana only Defiler of Faith's 2 life pays
/// its `{W}`. At 6 life the cast commits at 1; at 4 life the 5 owed can't be
/// paid, so the cast is neither offered nor accepted.
#[test]
fn noctis_reliquary_life_counts_the_defiler_once() {
    let (mut runner, reliquary, bears) = noctis_reliquary_board(6);
    assert!(offers_cast(&runner, reliquary));
    start_cast(&mut runner, reliquary);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DefilerPayment { .. }
        ),
        "expected Defiler of Faith's offer, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("paying Defiler of Faith's life must be accepted");
    match &runner.state().waiting_for {
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            choices,
            ..
        } => assert!(choices.contains(&bears), "sacrifice choices {choices:?}"),
        other => panic!("expected the sacrifice prompt, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("sacrificing Grizzly Bears must be accepted");
    assert_cast_committed(&runner, reliquary);
    assert_eq!(runner.state().players[0].life, 1);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);

    let (mut runner, reliquary, _) = noctis_reliquary_board(4);
    assert!(!offers_cast(&runner, reliquary));
    let card_id = runner.state().objects[&reliquary].card_id;
    let refused = runner.act(GameAction::CastSpell {
        object_id: reliquary,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(
            refused,
            Err(engine::game::engine::EngineError::ActionNotAllowed(_))
        ),
        "the cast must be refused, got {:?}",
        refused.map(|_| ())
    );
    assert_eq!(runner.state().players[0].life, 4);
    assert_eq!(runner.state().objects[&reliquary].zone, Zone::Graveyard);
}

// CR 601.2b + CR 601.2g + CR 601.2h: announce both disjunctions before
// activating mana abilities. No branch has been paid at the mana prompt.
fn announce_manual_branch(branch: usize, mode: Option<usize>) -> Board {
    let mut board = board(3, true, 3);
    let runner = &mut board.runner;
    manual_cast(runner, board.spell);
    choose_target(runner, board.victims[0]);
    for index in std::iter::once(branch).chain(mode) {
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::OptionalCostChoice {cost: AdditionalCost::Choice(options), ..} if options.len() == 2)
        );
        let answer = runner
            .act(GameAction::DecideOptionalCost { index })
            .unwrap();
        assert_eq!(forage_event_count(&answer.events), 0);
    }
    board
}

#[test]
fn announce_forage_exile_before_mana_then_choose_cards() {
    let Board {
        mut runner,
        spell,
        fodder,
        ..
    } = announce_manual_branch(0, Some(0));
    assert_in_mana_payment(&runner, "after announcing exile");
    assert!(fodder
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
    let mana = runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(forage_event_count(&mana.events), 0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::ExileFromZone { .. },
            count: 3,
            min_count: 3,
            ..
        }
    ));
    let paid = runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .unwrap();
    assert_eq!(forage_event_count(&paid.events), 1);
    assert!(fodder
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Exile));
    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().objects[&spell].additional_cost_payment_count,
        1
    );
}

#[test]
fn announce_forage_food_before_mana_then_sacrifice() {
    let Board {
        mut runner,
        spell,
        food,
        ..
    } = announce_manual_branch(0, Some(1));
    let food = food.unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            ..
        }
    ));
    let selection = runner
        .act(GameAction::SelectCards { cards: vec![food] })
        .unwrap();
    assert_eq!(forage_event_count(&selection.events), 0);
    assert_in_mana_payment(&runner, "after declaring the Food sacrifice");
    assert_eq!(runner.state().objects[&food].zone, Zone::Battlefield);
    let paid = runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(forage_event_count(&paid.events), 1);
    assert_eq!(runner.state().objects[&food].zone, Zone::Graveyard);
    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().objects[&spell].additional_cost_payment_count,
        1
    );
}

#[test]
fn announce_extra_black_before_mana_without_forage() {
    let Board {
        mut runner,
        spell,
        food,
        fodder,
        ..
    } = announce_manual_branch(1, None);
    assert_in_mana_payment(&runner, "after announcing the extra black mana");
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);
    let paid = runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(forage_event_count(&paid.events), 0);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    assert_eq!(
        runner.state().objects[&food.unwrap()].zone,
        Zone::Battlefield
    );
    assert!(fodder
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().objects[&spell].additional_cost_payment_count,
        1
    );
}

// CR 601.2h + CR 702.81a + CR 702.153a: after Molt Tender consumes the
// original creature, Corpse Lunge needs a discarded Dryad Arbor or a
// casualty sacrifice.
fn lunge_payments(lands: &[&str], casualty: Option<&str>) {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let target = s.add_creature(P1, "Colossal Dreadmaw", 6, 6).id();
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let spent = s.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let sacrifice = casualty.map(|name| {
        s.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
        s.add_real_card(P0, name, Zone::Battlefield, db)
    });
    s.with_mana_pool(P0, mana(&[(ManaType::Black, 2)]));
    let hand: Vec<_> = lands
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    let cost = ManaCost::Cost {
        generic: 2,
        shards: vec![ManaCostShard::Black],
    };
    let spell = if hand.is_empty() {
        s.add_spell_to_hand_from_oracle(P0, "Corpse Lunge", true, CORPSE_LUNGE)
            .with_mana_cost(cost)
            .id()
    } else {
        s.add_spell_to_graveyard(P0, "Corpse Lunge", true)
            .from_oracle_text(CORPSE_LUNGE)
            .with_mana_cost(cost)
            .id()
    };
    let mut r = if hand.is_empty() {
        s.build()
    } else {
        build_with_wrenn_and_six_emblem(s)
    };
    let mut events = manual_cast(&mut r, spell);
    for step in 0..4 {
        let action = match &r.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            } => GameAction::SelectCards {
                cards: vec![sacrifice.unwrap()],
            },
            WaitingFor::ManaPayment { .. } => break,
            _ => panic!(
                "unexpected declaration step {step} {}",
                r.waiting_for_kind()
            ),
        };
        events.extend(r.act(action).unwrap().events);
    }
    assert_in_mana_payment(&r, "Corpse Lunge");
    let pending = r.state().pending_cast.as_ref().unwrap();
    assert_eq!(
        pending.deferred_sacrificed_permanents.len(),
        usize::from(sacrifice.is_some())
    );
    assert_eq!(
        pending.unpaid_spell_costs.len(),
        1 + usize::from(!hand.is_empty())
    );
    events.extend(crate::support::tender_mana(
        &mut r,
        tender,
        spent,
        ManaType::Black,
    ));
    events.extend(r.act(GameAction::PassPriority).unwrap().events);
    let creature = sacrifice.or_else(|| hand.first().copied()).unwrap();
    let mut exile_count = 0;
    let mut prompts = 0;
    for _ in 0..2 {
        let cards = match &r.state().waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                choices,
                count: 1,
                ..
            } => {
                assert_eq!(choices, &hand);
                prompts += 1;
                vec![hand[0]]
            }
            WaitingFor::PayCost {
                kind:
                    PayCostKind::ExileFromZone {
                        zone: ExileCostSourceZone::Graveyard,
                    },
                choices,
                count: 1,
                ..
            } => {
                assert_eq!(choices, &[creature]);
                exile_count += 1;
                vec![creature]
            }
            WaitingFor::Priority { .. } => break,
            _ => panic!("unexpected settlement {}", r.waiting_for_kind()),
        };
        events.extend(r.act(GameAction::SelectCards { cards }).unwrap().events);
    }
    assert_eq!(prompts, usize::from(hand.len() > 1));
    assert_eq!(exile_count, 1);
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(r.state().objects[&creature].zone, Zone::Exile);
    if let Some(&land) = hand.first() {
        assert_eq!(discards_of(&events, land), 1);
    }
    if let Some(&other) = hand.get(1) {
        assert_eq!(r.state().objects[&other].zone, Zone::Hand);
    }
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == spell))
            .count(),
        1
    );
}

#[test]
fn filtered_exile_uses_casualty_without_discard() {
    lunge_payments(&[], Some("Grizzly Bears"));
}

#[test]
fn retraced_filtered_exile_uses_discarded_creature_land() {
    for hand in [&["Dryad Arbor"][..], &["Dryad Arbor", "Island"]] {
        lunge_payments(hand, None);
    }
}

#[test]
fn retraced_filtered_exile_uses_casualty_beside_land_discard() {
    for hand in [&["Island"][..], &["Island", "Swamp"]] {
        lunge_payments(hand, Some("Grizzly Bears"));
    }
}

// CR 601.2h + CR 701.59a: Spite sacrifices every permanent and
// discards the hand. The sacrificed Sphere supplies the missing two.
#[test]
fn determined_sacrifices_and_whole_hand_beside_evidence() {
    let db = crate::support::shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let unraveler = s.add_real_card(P0, "Conspiracy Unraveler", Zone::Battlefield, db);
    let sphere = s.add_real_card(P0, "Sphere of Resistance", Zone::Battlefield, db);
    let tender = s.add_real_card(P0, "Molt Tender", Zone::Battlefield, db);
    let spent = s.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let crusher = s.add_real_card(P0, "Ulamog's Crusher", Zone::Graveyard, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let spell = s.add_real_card(P0, "Kaervek's Spite", Zone::Hand, db);
    let mut r = s.build();
    let mut events = manual_cast(&mut r, spell);
    for step in 0..2 {
        let action = match r.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            _ => panic!(
                "unexpected Spite declaration step {step} {}",
                r.waiting_for_kind()
            ),
        };
        events.extend(r.act(action).unwrap().events);
    }
    events.extend(crate::support::tender_mana(
        &mut r,
        tender,
        spent,
        ManaType::Black,
    ));
    events.extend(r.act(GameAction::PassPriority).unwrap().events);
    assert!(matches!(&r.state().waiting_for, WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice, count: 4, choices, ..
    } if choices.len() == 4));
    events.extend(
        r.act(GameAction::SelectCards {
            cards: vec![tender, sphere, unraveler, island],
        })
        .unwrap()
        .events,
    );
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::CollectEvidenceChoice {
        minimum_mana_value: 10, cards, ..
    } if cards.contains(&sphere) && cards.contains(&crusher))
    );
    events.extend(
        r.act(GameAction::SelectCards {
            cards: vec![crusher, sphere],
        })
        .unwrap()
        .events,
    );
    assert_cast_committed(&r, spell);
    for card in [spent, crusher, sphere] {
        assert_eq!(r.state().objects[&card].zone, Zone::Exile);
    }
    for card in [tender, unraveler, island] {
        assert_eq!(r.state().objects[&card].zone, Zone::Graveyard);
    }
    assert_eq!(discards_of(&events, bears), 1);
    assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);
}
