//! Issue #10255: Elrond, Moon-Reader ("{5}{U}{U}: Exile up to two other target
//! nonland permanents you control. Return those cards to the battlefield under
//! their owner's control at the beginning of the next end step.") uses stack
//! targeting (CR 602.2b + CR 601.2c), including partial illegality at
//! resolution (CR 608.2b) and the optional zero-target branch (CR 115.6).
//!
//! Binding "those cards" to the published tracked set (CR 608.2c + CR 603.7a)
//! captures only the exile arrivals Elrond itself produced (CR 603.7c): a
//! target made illegal before resolution — even one already sitting in exile
//! from a responding spell — is excluded from the captured set and never
//! returns, a zero-target activation publishes an empty set and returns
//! nothing, and a returned permanent enters under its owner's control.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Elrond, Moon-Reader's verbatim printed Oracle text (LTC, {2}{U}, 3/3).
const ELROND: &str = "Whenever you activate an ability of a creature, draw a card. This ability triggers only once each turn.\n{5}{U}{U}: Exile up to two other target nonland permanents you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";

/// Ghostway's verbatim printed Oracle text (RVR, {2}{W}, instant).
const GHOSTWAY: &str = "Exile each creature you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";

/// Swords to Plowshares' verbatim printed Oracle text ({W}, instant).
const SWORDS: &str = "Exile target creature. Its controller gains life equal to its power.";

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

fn elrond_pool() -> Vec<ManaUnit> {
    pool(&[
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Blue,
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

fn add_elrond(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Elrond, Moon-Reader", 3, 3)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .with_subtypes(vec!["Elf", "Noble"])
        .from_oracle_text(ELROND)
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

/// Commit Elrond's `{5}{U}{U}` activation to the stack through public actions
/// without resolving it, so a player can respond before resolution.
fn activate_elrond_and_commit(runner: &mut GameRunner, elrond: ObjectId, targets: &[ObjectId]) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: elrond,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Elrond activation accepted");

    let mut remaining = targets.to_vec();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let slot = &target_slots[selection.current_slot];
                let choice = if let Some(pos) = remaining
                    .iter()
                    .position(|id| slot.legal_targets.contains(&TargetRef::Object(*id)))
                {
                    Some(TargetRef::Object(remaining.remove(pos)))
                } else {
                    assert!(
                        slot.optional,
                        "required slot {} had no remaining target in {:?}",
                        selection.current_slot, remaining
                    );
                    None
                };
                runner
                    .act(GameAction::ChooseTarget { target: choice })
                    .expect("target choice accepted");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("mana payment finalized from pool");
            }
            WaitingFor::Priority { .. } => {
                assert!(
                    remaining.is_empty(),
                    "all declared targets must have been assigned: {remaining:?}"
                );
                return;
            }
            other => panic!("unexpected prompt committing Elrond activation: {other:?}"),
        }
    }
    panic!("Elrond activation did not commit to Priority");
}

/// Assert that `delayed_index` is Elrond's tracked-set delayed return (never
/// the previous `TrackedSetFiltered { filter: ParentTarget }` shape), that its
/// tracked set holds `expected_members`, and that it pins their exile arrivals.
fn assert_elrond_delayed_return_pins(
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
            "Elrond's delayed return must bind a bare TrackedSet (not ParentTarget): {:?}",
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
        "tracked set {set_id:?} must contain only the arrivals Elrond actually exiled"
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
        "delayed return must pin only the legal target's exile arrival"
    );
}

/// CR 608.2b + CR 608.2c + CR 603.7a + CR 110.2: activate Elrond with two
/// targets, exile one of them in response with Swords to Plowshares so it is
/// already in exile and illegal when Elrond resolves, then verify that Elrond's
/// delayed trigger captures ONLY the legal target's exile arrival in its
/// tracked set and returns ONLY that arrival under its owner's control (leaving
/// the Swords-exiled target in exile).
#[test]
fn elrond_with_one_target_made_illegal_before_resolution_returns_only_legal_arrival() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island"]);
    let mut mana = elrond_pool();
    mana.extend(pool(&[ManaType::White]));
    scenario.with_mana_pool(P0, mana);

    // `legal_borrowed` is owned by P1 and controlled by P0 so returning it
    // also proves owner's control.
    let legal_borrowed = add_creature(&mut scenario, P1, P0, "Grizzly Bears", 2, 2, "{1}{G}");
    let exiled_in_response = add_creature(&mut scenario, P0, P0, "Llanowar Elves", 1, 1, "{G}");
    let untargeted = add_creature(&mut scenario, P0, P0, "Runeclaw Bear", 2, 2, "{1}{G}");
    let elrond = add_elrond(&mut scenario, P0);
    let swords = scenario
        .add_spell_to_hand_from_oracle(P0, "Swords to Plowshares", true, SWORDS)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();

    assert_eq!(runner.state().objects[&legal_borrowed].owner, P1);
    assert_eq!(runner.state().objects[&legal_borrowed].controller, P0);

    // 1. Activate Elrond targeting both creatures, stopping with it on the
    // stack (along with Elrond's own once-per-turn draw trigger on top).
    activate_elrond_and_commit(&mut runner, elrond, &[legal_borrowed, exiled_in_response]);
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Elrond's activation and its draw trigger are both on the stack"
    );

    // 2. Respond with Swords to Plowshares on `exiled_in_response` before
    // Elrond's ability resolves. `resolve()` resolves Swords first (exiling
    // `exiled_in_response` and making it an illegal target under CR 608.2b),
    // then Elrond's draw trigger, then Elrond's activated ability.
    let outcome = runner
        .cast(swords)
        .target_object(exiled_in_response)
        .resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "stack must finish resolving to Priority, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(runner.state().stack.is_empty());

    // Both creatures are in Exile now, but only `legal_borrowed` was exiled by
    // Elrond; `exiled_in_response` was exiled by Swords before Elrond resolved.
    assert_zone(
        &runner,
        legal_borrowed,
        Zone::Exile,
        "Elrond exiled legal target",
    );
    assert_zone(
        &runner,
        exiled_in_response,
        Zone::Exile,
        "Swords exiled the illegal target before Elrond resolved",
    );
    assert_zone(
        &runner,
        untargeted,
        Zone::Battlefield,
        "untargeted creature never left",
    );
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    assert_elrond_delayed_return_pins(&runner, 0, &[legal_borrowed]);

    // 3. At the next end step, only `legal_borrowed` returns — under P1's
    // (its owner's) control — while `exiled_in_response` stays in exile.
    advance_to_end_step(&mut runner);
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().delayed_triggers.is_empty());

    assert_zone(
        &runner,
        legal_borrowed,
        Zone::Battlefield,
        "the legal target's exile arrival returns",
    );
    assert_eq!(
        runner.state().objects[&legal_borrowed].controller,
        P1,
        "Elrond returns the card under its owner's control"
    );
    assert_zone(
        &runner,
        exiled_in_response,
        Zone::Exile,
        "the target exiled before resolution stays in exile",
    );
    assert_zone(
        &runner,
        untargeted,
        Zone::Battlefield,
        "untargeted creature stayed on battlefield",
    );
}

/// CR 115.6 + CR 608.2c + CR 603.3b: activating Elrond with zero targets
/// ("up to two") enters the optional-empty branch, publishes an empty tracked
/// set, and installs a delayed return with zero pins that returns nothing —
/// even when resolved BEFORE another player's Ghostway trigger while that
/// Ghostway's exiled creature is still in exile.
#[test]
fn elrond_zero_targets_publishes_empty_set_and_returns_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Island", "Island"]);
    scenario.with_mana_pool(
        P0,
        pool(&[ManaType::Colorless, ManaType::Colorless, ManaType::White]),
    );
    scenario.with_mana_pool(P1, elrond_pool());

    let p0_bear = add_creature(&mut scenario, P0, P0, "Grizzly Bears", 2, 2, "{1}{G}");
    let p0_ghostway = scenario
        .add_spell_to_hand_from_oracle(P0, "Ghostway", true, GHOSTWAY)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .id();
    let p1_elrond = add_elrond(&mut scenario, P1);
    let p1_other = add_creature(&mut scenario, P1, P1, "Llanowar Elves", 1, 1, "{G}");
    let mut runner = scenario.build();

    // 1. Active player P0 casts Ghostway, exiling `p0_bear` into tracked set 1.
    runner.cast(p0_ghostway).resolve();
    assert_zone(&runner, p0_bear, Zone::Exile, "Ghostway exiled P0's bear");
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    // 2. P0 passes priority to nonactive player P1, who activates Elrond with
    // ZERO targets ("up to two") despite having a legal target `p1_other`.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.activate(p1_elrond, 0).resolve();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_zone(
        &runner,
        p1_other,
        Zone::Battlefield,
        "Elrond with zero targets exiles nothing",
    );
    assert_eq!(runner.state().delayed_triggers.len(), 2);
    assert_elrond_delayed_return_pins(&runner, 1, &[]);
    let ghostway_set = match &runner.state().delayed_triggers[0].ability.effect {
        Effect::ChangeZoneAll {
            target: TargetFilter::TrackedSet { id },
            ..
        } => *id,
        other => panic!("unexpected Ghostway effect: {other:?}"),
    };
    let elrond_set = match &runner.state().delayed_triggers[1].ability.effect {
        Effect::ChangeZoneAll {
            target: TargetFilter::TrackedSet { id },
            ..
        } => *id,
        other => panic!("unexpected Elrond effect: {other:?}"),
    };
    assert_ne!(
        elrond_set, ghostway_set,
        "Elrond's zero-target resolution must publish its own empty set"
    );

    // 3. At P0's end step, APNAP order (CR 603.3b) puts P0's Ghostway trigger
    // on the bottom and P1's Elrond trigger on top. Resolve P1's trigger first:
    // `p0_bear` must stay in exile until P0's Ghostway trigger resolves.
    advance_to_end_step(&mut runner);
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(
        runner.state().stack.last().unwrap().controller,
        P1,
        "nonactive player P1's Elrond trigger is on top (CR 603.3b)"
    );

    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1);
    assert_zone(
        &runner,
        p0_bear,
        Zone::Exile,
        "Elrond's zero-target delayed return must not return P0's exiled bear",
    );

    runner.pass_both_players();
    assert!(runner.state().stack.is_empty());
    assert_zone(
        &runner,
        p0_bear,
        Zone::Battlefield,
        "P0's Ghostway trigger returns P0's bear",
    );
}

/// CR 400.7 + CR 603.7c: a permanent Elrond exiled that leaves exile and is
/// exiled again before the end step is a new object and stays in exile.
#[test]
fn elrond_leaves_reexiled_permanent_in_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island", "Island"]);
    let mut mana = elrond_pool();
    mana.extend(pool(&[ManaType::White, ManaType::Black]));
    scenario.with_mana_pool(P0, mana);
    let untouched = add_creature(&mut scenario, P0, P0, "Grizzly Bears", 2, 2, "{1}{G}");
    let reexiled = add_creature(&mut scenario, P0, P0, "Llanowar Elves", 1, 1, "{G}");
    let elrond = add_elrond(&mut scenario, P0);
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

    runner
        .activate(elrond, 0)
        .target_object(untouched)
        .target_object(reexiled)
        .resolve();

    let elrond_arrival = runner.state().objects[&reexiled].incarnation;
    assert_elrond_delayed_return_pins(&runner, 0, &[untouched, reexiled]);

    let result = runner.cast(pull).target_object(reexiled).resolve();
    assert_eq!(result.zone_of(reexiled), Zone::Graveyard);
    let result = runner.cast(cremate).target_object(reexiled).resolve();
    assert_eq!(result.zone_of(reexiled), Zone::Exile);
    assert_ne!(
        result.state().objects[&reexiled].incarnation,
        elrond_arrival,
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
