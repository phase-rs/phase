//! CR 406.6 + CR 607.2a + CR 205.2a + CR 603.4: Negative Zone Portal —
//! "At the beginning of your upkeep, if there are four or more creature cards
//! exiled with this artifact, flip a coin." The intervening-if counts only
//! CREATURE cards among the source-linked exiled pile, not every linked card.
//!
//! Drives verbatim Oracle text through the production pipeline: the activated
//! ability exiles cards from the opponent's graveyard (creating the links),
//! then the game advances to the controller's next upkeep where the trigger
//! either fires or fails its intervening-if. REVERT-FAIL: without the
//! card_types narrowing the comparison cannot even be built — the whole
//! trigger parses Unimplemented and never fires in either row.

use super::rules::{GameScenario, Phase, P0, P1};
use engine::game::scenario::GameRunner;
use engine::types::ability::AbilityKind;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, RandomDraw, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::zones::Zone;
use rand::Rng;

/// Negative Zone Portal — verbatim Oracle text (Scryfall).
const PORTAL_ORACLE: &str = concat!(
    "{2}, {T}: Exile target card from an opponent's graveyard. ",
    "If it's a creature card, draw a card.\n",
    "At the beginning of your upkeep, if there are four or more creature cards ",
    "exiled with this artifact, flip a coin. If you lose the flip, sacrifice ",
    "this artifact and return a card exiled with it at random to its owner's hand.",
);

fn generic_mana(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

fn activated_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|a| matches!(a.kind, AbilityKind::Activated))
        .expect("the portal has one activated ability")
}

/// Portal on P0's battlefield, P1's graveyard stocked with `creatures`
/// creature cards and `lands` land cards, libraries stocked so turns pass,
/// and a funded mana pool. Returns the runner, the portal, and the stocked
/// graveyard card ids (creatures first).
fn setup(creatures: usize, lands: usize) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let portal = scenario
        .add_artifact_from_oracle(P0, "Negative Zone Portal", PORTAL_ORACLE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let mut stocked = Vec::new();
    for i in 0..creatures {
        stocked.push(
            scenario
                .add_creature_to_graveyard(P1, &format!("Grizzly Bears {i}"), 2, 2)
                .id(),
        );
    }
    for i in 0..lands {
        stocked.push(
            scenario
                .add_land_to_graveyard(P1, &format!("Forest {i}"))
                .id(),
        );
    }
    // Stocked past the Portal draws plus turn draws so nobody decks out.
    for i in 0..12 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library Card {i}"));
        scenario.add_card_to_library_top(P1, &format!("P1 Library Card {i}"));
    }
    scenario.with_mana_pool(P0, generic_mana(10));
    (scenario.build(), portal, stocked)
}

/// Exile each of `cards` with the portal's activated ability through the
/// production activation pipeline (untapping between activations so all of
/// them resolve on the same turn).
fn exile_all(runner: &mut GameRunner, portal: ObjectId, cards: &[ObjectId]) {
    let idx = activated_index(runner, portal);
    for &card in cards {
        runner.activate(portal, idx).target_object(card).resolve();
        runner.advance_until_stack_empty();
        runner.state_mut().objects.get_mut(&portal).unwrap().tapped = false;
    }
    for &card in cards {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "reach-guard: every activated exile must resolve"
        );
    }
}

/// Advance to P0's next upkeep (through P1's intervening turn).
/// `advance_to_upkeep` is a no-op when already at an upkeep, so step off a
/// foreign upkeep before advancing again.
fn advance_to_p0_next_upkeep(runner: &mut GameRunner) {
    for _ in 0..4 {
        runner.advance_to_upkeep();
        if runner.state().active_player == P0 && runner.state().phase == Phase::Upkeep {
            break;
        }
        runner.advance_to_phase(Phase::End);
    }
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
}

fn portal_trigger_on_stack(runner: &GameRunner, portal: ObjectId) -> bool {
    runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == portal)
}

/// Threshold regression with its own positive control (CR 603.4): four
/// linked creature cards put the upkeep trigger on the stack, while three
/// creatures plus a linked land keep it off. Both legs run in ONE test so a
/// missing trigger fails the positive control instead of passing the
/// negative case vacuously. The negative absence is checked after EVERY
/// priority pass: an unconditional trigger would appear transiently and then
/// resolve away, so a single end-state check would pass vacuously on the
/// old unparsed-condition shape.
#[test]
fn portal_threshold_counts_only_linked_creature_cards() {
    // Positive control: four exiled creature cards meet the threshold.
    {
        let (mut runner, portal, stocked) = setup(4, 1);
        exile_all(&mut runner, portal, &stocked[..4]);
        advance_to_p0_next_upkeep(&mut runner);
        // Pass priority so the upkeep trigger (if any) goes on the stack.
        for _ in 0..4 {
            if portal_trigger_on_stack(&runner, portal) {
                break;
            }
            if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                runner.act(GameAction::PassPriority).expect("pass priority");
            } else {
                break;
            }
        }
        assert!(
            portal_trigger_on_stack(&runner, portal),
            "four exiled creature cards must fire the upkeep trigger"
        );
    }
    // Negative case: three creatures plus a linked land do NOT meet it.
    {
        let (mut runner, portal, stocked) = setup(3, 1);
        exile_all(&mut runner, portal, &stocked);
        advance_to_p0_next_upkeep(&mut runner);
        for _ in 0..6 {
            assert!(
                !portal_trigger_on_stack(&runner, portal),
                "the trigger must never fire with only three exiled creatures"
            );
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        assert!(
            runner.state().stack.is_empty(),
            "three creatures plus a land must not fire the trigger"
        );
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "reach-guard: the upkeep priority window must actually run, got {:?}",
            runner.state().waiting_for
        );
    }
}

/// Reset the game RNG to a fixed seed so upcoming flips and random picks are
/// deterministic. Mirrors `coin_flip_branch_targets::pin_outcomes`.
fn reset_rng(runner: &mut GameRunner, seed: u64) {
    let state = runner.state_mut();
    state.rng_seed = seed;
    state.rng_word_pos = 0;
    state.rng = GameRng::seed_from_u64(seed);
}

/// Force the next coin flips to the requested win/loss sequence by seed
/// search, then reset the game RNG to the found seed. Mirrors
/// `coin_flip_branch_targets::pin_outcomes`.
fn pin_outcomes(runner: &mut GameRunner, outcomes: &[bool]) {
    let seed = (0..100_000)
        .find(|&seed| {
            let mut rng = GameRng::seed_from_u64(seed);
            outcomes
                .iter()
                .all(|&won| rng.draw(RandomDraw::Outcome).random_bool(0.5) == won)
        })
        .expect("bounded seed search finds the requested outcome sequence");
    reset_rng(runner, seed);
}

/// Won/lost results of the flips in `events` (the Portal's controller flips).
fn flips_won(events: &[GameEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CoinFlipped { player_id, won } => {
                assert_eq!(*player_id, P0);
                Some(*won)
            }
            _ => None,
        })
        .collect()
}

/// Pass priority until the Portal upkeep trigger is on the stack, then
/// resolve everything, collecting events.
fn resolve_portal_upkeep_trigger(runner: &mut GameRunner, portal: ObjectId) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..8 {
        if portal_trigger_on_stack(runner, portal) {
            break;
        }
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    assert!(
        portal_trigger_on_stack(runner, portal),
        "the upkeep trigger must go on the stack"
    );
    for _ in 0..40 {
        if runner.state().stack.is_empty() {
            break;
        }
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    assert!(
        runner.state().stack.is_empty(),
        "the trigger must resolve, stuck at {:?}",
        runner.state().waiting_for
    );
    events
}

/// A won flip leaves the Portal and its whole pile in place: the sacrifice
/// and the return both live in the loss branch, so neither may run.
#[test]
fn portal_win_leaves_portal_and_pile_in_place() {
    let (mut runner, portal, stocked) = setup(4, 1);
    exile_all(&mut runner, portal, &stocked);
    pin_outcomes(&mut runner, &[true]);
    advance_to_p0_next_upkeep(&mut runner);
    let events = resolve_portal_upkeep_trigger(&mut runner, portal);
    assert_eq!(
        flips_won(&events),
        vec![true],
        "the pinned flip must resolve as a win"
    );
    assert_eq!(
        runner.state().objects[&portal].zone,
        Zone::Battlefield,
        "a won flip must not sacrifice the Portal"
    );
    for &card in &stocked {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "a won flip must leave the pile in place"
        );
    }
}

/// A lost flip sacrifices the Portal and returns exactly one randomly
/// selected linked card to its owner's hand.
#[test]
fn portal_loss_sacrifices_and_returns_exactly_one_linked_card() {
    let (mut runner, portal, stocked) = setup(4, 1);
    exile_all(&mut runner, portal, &stocked);
    pin_outcomes(&mut runner, &[false]);
    advance_to_p0_next_upkeep(&mut runner);
    let events = resolve_portal_upkeep_trigger(&mut runner, portal);
    assert_eq!(
        flips_won(&events),
        vec![false],
        "the pinned flip must resolve as a loss"
    );
    assert_eq!(
        runner.state().objects[&portal].zone,
        Zone::Graveyard,
        "a lost flip sacrifices the Portal"
    );
    let returned: Vec<ObjectId> = stocked
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].zone != Zone::Exile)
        .collect();
    assert_eq!(
        returned.len(),
        1,
        "exactly one linked card returns, got {returned:?}"
    );
    assert!(
        runner.state().players[P1.0 as usize]
            .hand
            .contains(&returned[0]),
        "the returned card goes to its owner's (P1's) hand"
    );
}

/// The loss-branch return pool is every linked card, not the
/// creature-filtered pile the intervening-if counts: some seed loses the
/// flip with the exiled land as the random return. The bounded search is
/// self-healing across RNG-consumption changes (a hardcoded seed would not
/// be); the panic diagnoses a creature-only pool.
#[test]
fn portal_loss_can_return_the_exiled_land() {
    for seed in 0..1000u64 {
        let (mut runner, portal, stocked) = setup(4, 1);
        exile_all(&mut runner, portal, &stocked);
        reset_rng(&mut runner, seed);
        advance_to_p0_next_upkeep(&mut runner);
        resolve_portal_upkeep_trigger(&mut runner, portal);
        // setup stocks creatures first, then lands.
        let land = *stocked.last().unwrap();
        if runner.state().objects[&portal].zone == Zone::Graveyard
            && runner.state().players[P1.0 as usize].hand.contains(&land)
        {
            return;
        }
    }
    panic!("no seed in 0..1000 loses the flip with the land returned — the return pool may exclude noncreatures");
}

/// RESOLVER: the linked-exile count over production-built links — unfiltered
/// counts every linked card (3), the creature narrowing counts only linked
/// creature cards (2). The links come from the Portal's activated ability
/// through the production activation pipeline, not hand-built state.
#[test]
fn linked_exile_count_narrows_over_production_links() {
    use engine::game::quantity::resolve_quantity;
    use engine::types::ability::{QuantityExpr, QuantityRef, TypeFilter};

    let (mut runner, portal, stocked) = setup(2, 1);
    exile_all(&mut runner, portal, &stocked);
    let state = runner.state();
    let unfiltered = QuantityExpr::Ref {
        qty: QuantityRef::CardsExiledBySource {
            card_types: Vec::new(),
        },
    };
    assert_eq!(resolve_quantity(state, &unfiltered, P0, portal), 3);
    let creatures = QuantityExpr::Ref {
        qty: QuantityRef::CardsExiledBySource {
            card_types: vec![TypeFilter::Creature],
        },
    };
    assert_eq!(
        resolve_quantity(state, &creatures, P0, portal),
        2,
        "only the two linked creature cards count"
    );
}

/// SHAPE: the full Portal text parses the upkeep trigger with a
/// `QuantityComparison(CardsExiledBySource{[Creature]} GE 4)` intervening-if
/// and no `Effect::Unimplemented` anywhere — the old shape left the
/// condition null and the whole body unimplemented.
#[test]
fn portal_upkeep_trigger_shape_has_filtered_count_condition() {
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::{
        Comparator, Effect, QuantityExpr, QuantityRef, TriggerCondition, TypeFilter,
    };

    let parsed = parse_oracle_text(
        PORTAL_ORACLE,
        "Negative Zone Portal",
        &[],
        &["Artifact".to_string()],
        &[],
    );
    assert_eq!(parsed.abilities.len(), 1, "one activated ability");
    assert_eq!(parsed.triggers.len(), 1, "one upkeep trigger");
    let trigger = &parsed.triggers[0];
    let Some(TriggerCondition::QuantityComparison {
        lhs,
        comparator,
        rhs,
    }) = trigger.condition.as_ref()
    else {
        panic!(
            "the upkeep trigger must carry a quantity comparison, got {:?}",
            trigger.condition
        );
    };
    assert!(
        matches!(comparator, Comparator::GE),
        "four-or-more must be GE, got {comparator:?}"
    );
    assert!(
        matches!(
            lhs,
            QuantityExpr::Ref {
                qty: QuantityRef::CardsExiledBySource { card_types },
            } if card_types == &vec![TypeFilter::Creature]
        ),
        "the count must narrow to creature cards, got {lhs:?}"
    );
    assert!(
        matches!(rhs, QuantityExpr::Fixed { value: 4 }),
        "the threshold must be 4, got {rhs:?}"
    );
    let mut node = trigger.execute.as_deref();
    while let Some(def) = node {
        assert!(
            !matches!(def.effect.as_ref(), Effect::Unimplemented { .. }),
            "reach-guard: no Unimplemented allowed, got {:?}",
            def.effect
        );
        node = def.sub_ability.as_deref();
    }

    // BRANCH: the flip keeps its whole lose sentence — the sacrifice AND the
    // random return both live in lose_effect (the Oracle text states no win
    // branch). A post-flip continuation (the escape F1 closed) fails the
    // lose walk below.
    let mut saw_flip = false;
    let mut node = trigger.execute.as_deref();
    while let Some(def) = node {
        if let Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } = def.effect.as_ref()
        {
            saw_flip = true;
            assert!(
                win_effect.is_none(),
                "the Oracle text states no win branch, got {win_effect:?}"
            );
            let lose = lose_effect.as_ref().expect("the lose branch must exist");
            let mut seen = Vec::new();
            let mut saw_sacrifice = false;
            let mut saw_return_to_hand = false;
            let mut lose_node = Some(lose.as_ref());
            while let Some(lose_def) = lose_node {
                match lose_def.effect.as_ref() {
                    Effect::Sacrifice { .. } => saw_sacrifice = true,
                    Effect::ChangeZone { destination, .. } if *destination == Zone::Hand => {
                        saw_return_to_hand = true
                    }
                    Effect::Unimplemented { .. } => {
                        panic!(
                            "reach-guard: no Unimplemented in the lose branch, got {:?}",
                            lose_def.effect
                        )
                    }
                    other => seen.push(format!("{other:?}")),
                }
                lose_node = lose_def.sub_ability.as_deref();
            }
            assert!(saw_sacrifice, "the lose branch must sacrifice the Portal");
            assert!(
                saw_return_to_hand,
                "the lose branch must return a linked card to hand, other nodes: {seen:?}"
            );
        }
        node = def.sub_ability.as_deref();
    }
    assert!(saw_flip, "the trigger body must flip a coin");
}
