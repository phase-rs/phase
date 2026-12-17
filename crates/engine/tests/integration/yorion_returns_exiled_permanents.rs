//! Issue #10255: Yorion, Sky Nomad ("When Yorion enters, exile any number of
//! other nonland permanents you own and control. Return those cards to the
//! battlefield at the beginning of the next end step.") publishes its exile set
//! on resolution-choice completion (CR 608.2d), not through stack targeting.
//!
//! Binding the plural demonstrative "those cards" to the published tracked set
//! (CR 608.2c + CR 603.7a) pins only the chosen exile arrivals (CR 603.7c):
//! unchosen permanents stay untouched, an empty choice publishes an empty set
//! that returns nothing (and never steals an earlier spell's exiled cards), and
//! a permanent that left exile and was exiled again is a new object (CR 400.7).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, EffectKind, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Yorion, Sky Nomad's verbatim printed Oracle text (IKO, {3}{W/U}{W/U}, 4/5).
const YORION: &str = "Companion \u{2014} Your starting deck contains at least twenty cards more than the minimum deck size. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nFlying\nWhen Yorion enters, exile any number of other nonland permanents you own and control. Return those cards to the battlefield at the beginning of the next end step.";

/// Ghostway's verbatim printed Oracle text (RVR, {2}{W}, instant).
const GHOSTWAY: &str = "Exile each creature you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

fn yorion_pool() -> Vec<ManaUnit> {
    pool(&[
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::White,
        ManaType::Blue,
    ])
}

fn add_creature(
    scenario: &mut GameScenario,
    owner: PlayerId,
    controller: PlayerId,
    name: &str,
    power: i32,
    toughness: i32,
    mana_cost: &str,
) -> ObjectId {
    scenario
        .add_creature(owner, name, power, toughness)
        .with_mana_cost(parse_mtgjson_mana_cost(mana_cost))
        .controlled_by(controller)
        .id()
}

fn add_artifact(
    scenario: &mut GameScenario,
    owner: PlayerId,
    controller: PlayerId,
    name: &str,
    mana_cost: &str,
) -> ObjectId {
    scenario
        .add_artifact_from_oracle(owner, name, "")
        .with_mana_cost(parse_mtgjson_mana_cost(mana_cost))
        .controlled_by(controller)
        .id()
}

fn add_yorion_to_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Yorion, Sky Nomad", 4, 5)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{W/U}{W/U}"))
        .with_subtypes(vec!["Bird", "Serpent"])
        .from_oracle_text_with_keywords(&["Companion", "Flying"], YORION)
        .id()
}

fn assert_zone(runner: &GameRunner, id: ObjectId, zone: Zone, why: &str) {
    assert_eq!(runner.state().objects[&id].zone, zone, "{why}");
}

/// Pass priority and skip combat until the next end step begins, stopping
/// before the end step's triggers resolve.
fn advance_to_end_step(runner: &mut GameRunner) {
    for _ in 0..200 {
        if runner.state().phase == Phase::End {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt while driving: {other:?}"),
        };
        runner.act(action).expect("driver action accepted");
    }
    panic!("never reached the end step");
}

/// Assert that `delayed_index` is Yorion's tracked-set delayed return (never
/// the previous `TrackedSetFiltered { filter: ParentTarget }` shape), that its
/// tracked set holds `expected_members`, and that it pins their exile arrivals.
fn assert_yorion_delayed_return_pins(
    runner: &GameRunner,
    delayed_index: usize,
    expected_members: &[ObjectId],
) {
    let delayed = &runner.state().delayed_triggers[delayed_index];
    let Effect::ChangeZoneAll {
        origin: Some(Zone::Exile),
        destination: Zone::Battlefield,
        target: TargetFilter::TrackedSet { id: set_id },
        ..
    } = &delayed.ability.effect
    else {
        panic!(
            "Yorion's delayed return must bind a bare TrackedSet (not ParentTarget): {:?}",
            delayed.ability.effect
        );
    };
    let mut actual_members = runner
        .state()
        .tracked_object_sets
        .get(set_id)
        .cloned()
        .unwrap_or_default();
    let mut want_members = expected_members.to_vec();
    actual_members.sort_unstable();
    want_members.sort_unstable();
    assert_eq!(
        actual_members, want_members,
        "tracked set {set_id:?} must contain only Yorion's chosen exile arrivals"
    );

    let mut expected_pins: Vec<ObjectIncarnationRef> = expected_members
        .iter()
        .map(|id| ObjectIncarnationRef::of(*id, runner.state().objects[id].incarnation))
        .collect();
    let mut actual_pins = delayed.ability.target_incarnations.clone();
    expected_pins.sort_by_key(|pin| pin.object_id);
    actual_pins.sort_by_key(|pin| pin.object_id);
    assert_eq!(
        actual_pins, expected_pins,
        "each chosen exile arrival must be pinned at delayed-trigger creation"
    );
}

/// CR 608.2d + CR 608.2c + CR 603.7a: casting Yorion prompts at resolution for
/// any number of other nonland permanents its controller owns and controls,
/// captures only the chosen exile arrivals in the tracked set, and returns
/// only those arrivals at the beginning of the next end step.
#[test]
fn yorion_returns_only_chosen_exile_arrivals_at_next_end_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, yorion_pool());
    let chosen_bear = add_creature(&mut scenario, P0, P0, "Grizzly Bears", 2, 2, "{1}{G}");
    let chosen_artifact = add_artifact(&mut scenario, P0, P0, "Sol Ring", "{1}");
    let unchosen_bear = add_creature(&mut scenario, P0, P0, "Runeclaw Bear", 2, 2, "{1}{G}");
    let borrowed_bear = add_creature(&mut scenario, P1, P0, "Borrowed Bear", 2, 2, "{1}{G}");
    let own_land = scenario.add_land(P0, "Plains").id();
    let opp_bear = add_creature(&mut scenario, P1, P1, "Opponent Bear", 2, 2, "{1}{G}");
    let yorion = add_yorion_to_hand(&mut scenario, P0);
    let mut runner = scenario.build();

    let unchosen_incarnation = runner.state().objects[&unchosen_bear].incarnation;

    // Cast Yorion through the production casting pipeline; resolution halts at
    // Yorion's ETB EffectZoneChoice prompt (CR 608.2d).
    let outcome = runner.cast(yorion).resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        min_count,
        up_to,
        effect_kind,
        destination,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "Yorion's ETB must pause on EffectZoneChoice (CR 608.2d), got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, P0, "Yorion's controller makes the exile choice");
    assert_eq!(*effect_kind, EffectKind::ChangeZone);
    assert_eq!(*destination, Some(Zone::Exile));
    assert!(*up_to && *min_count == 0, "choice is 'any number'");
    let mut offered = cards.clone();
    offered.sort_unstable();
    let mut expected_eligible = vec![chosen_bear, chosen_artifact, unchosen_bear];
    expected_eligible.sort_unstable();
    assert_eq!(
        offered, expected_eligible,
        "only other nonland permanents owned and controlled by P0 are eligible"
    );

    // Choose a proper subset of eligible permanents.
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen_bear, chosen_artifact],
        })
        .expect("Yorion exile selection must be accepted");
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Yorion's ETB must complete back to Priority, got {:?}",
        runner.state().waiting_for
    );

    assert_zone(&runner, chosen_bear, Zone::Exile, "chosen bear exiled");
    assert_zone(
        &runner,
        chosen_artifact,
        Zone::Exile,
        "chosen artifact exiled",
    );
    assert_zone(
        &runner,
        unchosen_bear,
        Zone::Battlefield,
        "unchosen bear stayed on battlefield",
    );
    assert_zone(
        &runner,
        yorion,
        Zone::Battlefield,
        "Yorion stayed on battlefield",
    );
    assert_zone(
        &runner,
        borrowed_bear,
        Zone::Battlefield,
        "non-owned permanent stayed on battlefield",
    );
    assert_zone(
        &runner,
        own_land,
        Zone::Battlefield,
        "land stayed on battlefield",
    );
    assert_zone(
        &runner,
        opp_bear,
        Zone::Battlefield,
        "opponent permanent stayed on battlefield",
    );

    let chosen_bear_exile_inc = runner.state().objects[&chosen_bear].incarnation;
    let chosen_artifact_exile_inc = runner.state().objects[&chosen_artifact].incarnation;
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "Yorion installs one delayed return"
    );
    assert_yorion_delayed_return_pins(&runner, 0, &[chosen_bear, chosen_artifact]);

    advance_to_end_step(&mut runner);
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "end step finishes at Priority"
    );
    assert!(runner.state().delayed_triggers.is_empty());

    for (id, exile_inc) in [
        (chosen_bear, chosen_bear_exile_inc),
        (chosen_artifact, chosen_artifact_exile_inc),
    ] {
        assert_zone(
            &runner,
            id,
            Zone::Battlefield,
            "chosen arrival returns at the next end step",
        );
        assert_eq!(runner.state().objects[&id].controller, P0);
        assert!(
            runner.state().objects[&id].incarnation > exile_inc,
            "returned permanent is a new battlefield object"
        );
    }
    assert_zone(
        &runner,
        unchosen_bear,
        Zone::Battlefield,
        "unchosen bear remained on battlefield",
    );
    assert_eq!(
        runner.state().objects[&unchosen_bear].incarnation,
        unchosen_incarnation,
        "unchosen bear never left the battlefield"
    );
}

/// CR 608.2d + CR 608.2c: answering Yorion's resolution choice with zero cards
/// publishes an empty tracked set. Its delayed return captures zero arrivals
/// and returns nothing at the end step — even when an earlier spell already
/// published a nonempty exile set (ordered underneath so Yorion's trigger
/// resolves first while that card is still in exile).
#[test]
fn yorion_empty_choice_returns_nothing_and_does_not_steal_earlier_exile_set() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut mana = yorion_pool();
    mana.extend(pool(&[
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::White,
    ]));
    scenario.with_mana_pool(P0, mana);
    let ghostway_bear = add_creature(&mut scenario, P0, P0, "Grizzly Bears", 2, 2, "{1}{G}");
    let own_artifact = add_artifact(&mut scenario, P0, P0, "Sol Ring", "{1}");
    let ghostway = scenario
        .add_spell_to_hand_from_oracle(P0, "Ghostway", true, GHOSTWAY)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .id();
    let yorion = add_yorion_to_hand(&mut scenario, P0);
    let mut runner = scenario.build();

    let artifact_incarnation = runner.state().objects[&own_artifact].incarnation;

    // 1. Ghostway publishes a nonempty exile set containing `ghostway_bear`.
    runner.cast(ghostway).resolve();
    assert_zone(
        &runner,
        ghostway_bear,
        Zone::Exile,
        "Ghostway exiled the bear",
    );
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    // 2. Cast Yorion and submit an empty selection at the ETB choice prompt.
    let outcome = runner.cast(yorion).resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        up_to,
        min_count,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "Yorion's ETB must pause on EffectZoneChoice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, P0);
    assert!(*up_to && *min_count == 0);
    assert_eq!(cards.as_slice(), &[own_artifact]);

    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("empty Yorion choice must be accepted");
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    assert_zone(
        &runner,
        own_artifact,
        Zone::Battlefield,
        "declined artifact remained on battlefield",
    );
    assert_eq!(runner.state().delayed_triggers.len(), 2);
    // Index 1 is Yorion's delayed trigger: bare TrackedSet bound to an empty
    // set, distinct from Ghostway's set, with zero pins.
    assert_yorion_delayed_return_pins(&runner, 1, &[]);
    let ghostway_set = match &runner.state().delayed_triggers[0].ability.effect {
        Effect::ChangeZoneAll {
            target: TargetFilter::TrackedSet { id },
            ..
        } => *id,
        other => panic!("unexpected Ghostway effect: {other:?}"),
    };
    let yorion_set = match &runner.state().delayed_triggers[1].ability.effect {
        Effect::ChangeZoneAll {
            target: TargetFilter::TrackedSet { id },
            ..
        } => *id,
        other => panic!("unexpected Yorion effect: {other:?}"),
    };
    assert_ne!(
        yorion_set, ghostway_set,
        "Yorion's empty choice must publish its own set, not reuse Ghostway's"
    );

    // 3. Advance to the end step. Both delayed triggers belong to P0, so P0
    // orders them (CR 603.3b): place Ghostway on the bottom and Yorion on top
    // so Yorion resolves FIRST while `ghostway_bear` is still in exile.
    advance_to_end_step(&mut runner);
    let WaitingFor::OrderTriggers { player, triggers } = runner.state().waiting_for.clone() else {
        panic!(
            "two P0 end-step triggers must prompt OrderTriggers, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(triggers.len(), 2);
    let ghostway_idx = triggers
        .iter()
        .position(|t| t.source_id == ghostway)
        .expect("Ghostway trigger present");
    let yorion_idx = triggers
        .iter()
        .position(|t| t.source_id == yorion)
        .expect("Yorion trigger present");
    // In `OrderTriggers`, index 0 is pushed onto the stack first (bottom) and
    // the last entry is pushed last (top, resolves first).
    runner
        .act(GameAction::OrderTriggers {
            order: vec![ghostway_idx, yorion_idx],
        })
        .expect("trigger order accepted");
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(
        runner.state().stack.last().unwrap().source_id,
        yorion,
        "Yorion's empty delayed trigger resolves first"
    );

    // Resolve ONLY Yorion's delayed trigger.
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1);
    assert_zone(
        &runner,
        ghostway_bear,
        Zone::Exile,
        "Yorion's empty choice must not return Ghostway's exiled bear",
    );
    assert_eq!(
        runner.state().objects[&own_artifact].incarnation,
        artifact_incarnation,
        "unchosen artifact was untouched"
    );

    // Resolve Ghostway's delayed trigger next.
    runner.pass_both_players();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_zone(
        &runner,
        ghostway_bear,
        Zone::Battlefield,
        "Ghostway's own delayed trigger returns its exiled bear",
    );
}

/// CR 400.7 + CR 603.7c: a permanent Yorion exiled that leaves exile and is
/// exiled again before the end step is a new object and stays in exile.
#[test]
fn yorion_leaves_reexiled_permanent_in_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"]);
    let mut mana = yorion_pool();
    mana.extend(pool(&[ManaType::White, ManaType::Black]));
    scenario.with_mana_pool(P0, mana);
    let untouched = add_creature(&mut scenario, P0, P0, "Grizzly Bears", 2, 2, "{1}{G}");
    let reexiled = add_creature(&mut scenario, P0, P0, "Runeclaw Bear", 2, 2, "{1}{G}");
    let yorion = add_yorion_to_hand(&mut scenario, P0);
    let pull = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Pull from Eternity",
            true,
            "Put target face-up exiled card into its owner's graveyard.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let cremate = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Cremate",
            true,
            "Exile target card from a graveyard.\nDraw a card.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{B}"))
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(yorion).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::EffectZoneChoice { player, .. } if *player == P0
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![untouched, reexiled],
        })
        .expect("Yorion selection accepted");
    runner.advance_until_stack_empty();

    let yorion_arrival = runner.state().objects[&reexiled].incarnation;
    assert_yorion_delayed_return_pins(&runner, 0, &[untouched, reexiled]);

    let result = runner.cast(pull).target_object(reexiled).resolve();
    assert_eq!(result.zone_of(reexiled), Zone::Graveyard);
    let result = runner.cast(cremate).target_object(reexiled).resolve();
    assert_eq!(result.zone_of(reexiled), Zone::Exile);
    assert_ne!(
        result.state().objects[&reexiled].incarnation,
        yorion_arrival,
        "Cremate's exile is a new object"
    );

    advance_to_end_step(&mut runner);
    runner.advance_until_stack_empty();
    assert!(runner.state().delayed_triggers.is_empty());
    assert_zone(
        &runner,
        untouched,
        Zone::Battlefield,
        "the untouched exile arrival returns",
    );
    assert_zone(
        &runner,
        reexiled,
        Zone::Exile,
        "the re-exiled card is a new object and stays in exile",
    );
}
