//! Regression coverage for issue #11680: Feed the Cycle's additional cost is a
//! Choice between the forage action and a mana payment. The OneOf branch must
//! be judged and paid per branch, and the cast must still reach its
//! creature-or-planeswalker target declaration.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, AdditionalCost, Effect, EffectScope,
    ReplacementDefinition, TapStateChange, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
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
        .counters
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
/// in the graveyard. After choosing forage and submitting the Ghouls, the cast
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
    let WaitingFor::PayCost {
        kind:
            PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected the forage exile prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: ghouls.clone(),
            })
            .expect("choosing the three Ghouls must be accepted")
            .events,
    );

    assert_in_mana_payment(&runner, "after the exile selection");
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
            matches!(action, GameAction::TapLandForMana { selection }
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

    let commit = runner
        .act(GameAction::PassPriority)
        .expect("the payment commit pays {1}{B} and exiles the Ghouls");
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
    assert!(choices.contains(&elves), "the Elves can pay the exile cost");
    runner
        .act(GameAction::SelectCards { cards: vec![elves] })
        .expect("choosing the Elves must be accepted");

    assert_in_mana_payment(&runner, "after the exile selection");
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
        .expect("the chosen Elves can still tap for mana");
    runner
        .act(GameAction::PassPriority)
        .expect("the commit pays {1}{B}{B} and exiles the Elves");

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

/// CR 118.3 + CR 601.2g-h: cards chosen for the forage exile are held for it
/// until the commit. They are still in the graveyard during the mana-ability
/// window, but Rubble Rouser's mana ability can't exile them for its own cost:
/// its prompt offers only the fourth card. The commit then exiles the held
/// three for the forage, publishes one Forage, and the cast completes.
#[test]
fn held_forage_cards_cannot_pay_a_mana_abilitys_exile_cost() {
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
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: fodder.clone(),
            })
            .expect("choosing three cards must be accepted")
            .events,
    );
    assert_in_mana_payment(&runner, "after the exile selection");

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
            WaitingFor::PayCost { choices, .. } => {
                assert!(
                    fodder.iter().all(|id| !choices.contains(id)),
                    "CR 118.3: cards held for the forage can't pay Rubble Rouser's cost: \
                     {choices:?}"
                );
                assert_eq!(choices, vec![spare]);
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
        "CR 601.2g: the held cards stay in the graveyard until the commit"
    );
    assert_eq!(forage_event_count(&events), 0);

    let commit = runner
        .act(GameAction::PassPriority)
        .expect("the commit pays {1}{B} and exiles the held cards");
    assert_cast_committed(&runner, spell);
    assert!(fodder
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Exile));
    assert_eq!(forage_event_count(&commit.events), 1);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}
