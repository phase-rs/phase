//! Regression for Devour co-entry (CR 702.82 / CR 614.12a / CR 614.13a-b):
//! when one or more Devour creatures enter the battlefield simultaneously with
//! other permanents (via a single `Effect::ChangeZoneAll`), the as-enters Devour
//! sacrifice MUST NOT be able to sacrifice:
//!   * the devourer itself (CR 614.13a — the permanent that's entering),
//!   * any other object entering at the same time (CR 614.13a),
//!   * a co-entering second devourer (CR 614.12a + CR 614.13a — both choices are
//!     made before either devourer "enters", so neither can devour the other).
//!
//! Both tests dispatch `ChangeZoneAll` through the depth-zero ability-chain
//! boundary used by production reanimation, then drive its public choices.
//! Synthetic objects avoid card-data while the Devour replacement mirrors
//! `database::synthesis::synthesize_devour`.

use engine::game::effects::change_zone::resolve;
use engine::game::effects::resolve_ability_chain;
use engine::game::effects::sacrifice;
use engine::game::engine::apply_as_current;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, ControllerRef, Effect, QuantityExpr, QuantityRef,
    ReplacementDefinition, ResolvedAbility, TargetFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

/// Build the Devour-N as-enters replacement, mirroring
/// `database::synthesis::synthesize_devour`: a `Moved` replacement valid on
/// SelfRef whose `execute` is a ranged (up-to, min 0) `Sacrifice` over
/// "creatures you control", chained to a self-targeted `PutCounter`.
fn devour_replacement(n: i32) -> ReplacementDefinition {
    // Mirror `synthesize_devour` exactly: for n == 1 the per-creature counter
    // count is a bare `Ref` (no Multiply); only n > 1 wraps it in `Multiply`.
    let counter_count = if n == 1 {
        QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        }
    } else {
        QuantityExpr::Multiply {
            factor: n,
            inner: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            }),
        }
    };
    let put_counters = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            count: counter_count,
            target: TargetFilter::SelfRef,
        },
    );
    let sacrifice = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Sacrifice {
            target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            count: QuantityExpr::up_to(QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You),
                    ),
                },
            })
            .into(),
            min_count: 0,
        },
    )
    .sub_ability(put_counters);

    ReplacementDefinition {
        event: ReplacementEvent::Moved,
        execute: Some(Box::new(sacrifice)),
        valid_card: Some(TargetFilter::SelfRef),
        ..ReplacementDefinition::new(ReplacementEvent::Moved)
    }
}

/// Create a creature in `zone` controlled/owned by P0.
fn make_creature(state: &mut GameState, id: u64, name: &str, zone: Zone) -> ObjectId {
    let oid = create_object(state, CardId(id), PlayerId(0), name.to_string(), zone);
    state
        .objects
        .get_mut(&oid)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);
    oid
}

/// Create a Devour-N creature in Exile (so a `ChangeZoneAll { Exile -> Battlefield }`
/// co-entry brings it in alongside the other Exile members).
fn make_devourer_in_exile(state: &mut GameState, id: u64, name: &str, n: i32) -> ObjectId {
    let oid = make_creature(state, id, name, Zone::Exile);
    state.objects.get_mut(&oid).unwrap().replacement_definitions =
        vec![devour_replacement(n)].into();
    oid
}

/// CR 614.13a: a Devour creature entering simultaneously with an ordinary
/// creature (one `ChangeZoneAll`) cannot devour that co-arriver, nor itself; a
/// pre-existing battlefield creature IS eligible. The co-arriver survives.
///
/// MUST FAIL on origin/main: without the pre-entry snapshot the devourer's
/// eligible pool would include itself (a creature it controls).
#[test]
fn devour_cannot_eat_simultaneous_co_arrival() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    // A creature already on the battlefield — the only legal devour victim.
    let preexisting = make_creature(&mut state, 10, "Pre-Existing Bear", Zone::Battlefield);

    // The devourer and an ordinary creature both wait in Exile and co-enter via
    // one ChangeZoneAll. The pre-entry snapshot is captured before EITHER enters
    // (= {preexisting}), so the co-arriver is excluded regardless of the
    // (unordered) entry order.
    let devourer = make_devourer_in_exile(&mut state, 20, "Devourer", 1);
    let co_arriver = make_creature(&mut state, 30, "Co-Arriver", Zone::Exile);

    let ability = ResolvedAbility::new(
        Effect::ChangeZoneAll {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            origin: Some(Zone::Exile),
            destination: Zone::Battlefield,
            target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            enters_under: None,
            enter_tapped: engine::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            library_position: None,
            library_shuffle: Default::default(),
            random_order: false,
            host_restriction: None,
        },
        vec![],
        ObjectId(100),
        PlayerId(0),
    );

    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

    // The devourer's as-enters sacrifice must surface its eligible-pool prompt.
    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
        panic!(
            "expected Devour sacrifice EffectZoneChoice, got {:?}",
            state.waiting_for
        );
    };
    assert!(
        cards.contains(&preexisting),
        "pre-existing battlefield creature must be a legal devour victim; pool={cards:?}"
    );
    assert!(
        !cards.contains(&devourer),
        "CR 614.13a: a devourer cannot sacrifice itself; pool={cards:?}"
    );
    assert!(
        !cards.contains(&co_arriver),
        "CR 614.13a: a co-entering creature cannot be devoured; pool={cards:?}"
    );

    // Decline the sacrifice (min 0) — the co-arriver must still enter and survive.
    apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] })
        .expect("decline devour sacrifice");

    assert_eq!(
        state.objects[&co_arriver].zone,
        Zone::Battlefield,
        "the co-arriver must finish entering the battlefield"
    );
    assert_eq!(
        state.objects[&devourer].zone,
        Zone::Battlefield,
        "the devourer entered the battlefield"
    );
}

/// CR 614.12a + CR 614.13a (the strict case): two Devour creatures co-entering
/// via one `ChangeZoneAll` cannot devour each other — both as-enters choices are
/// made before either is considered "entered". After devourer A eats one
/// pre-existing creature, devourer B's prompt must appear (park/resume works,
/// no clobber/deadlock) and B's pool must EXCLUDE devourer A entirely (not just
/// the creature A ate) and exclude B itself.
///
/// MUST FAIL on origin/main: with no persisted pre-entry snapshot, B's pool
/// would include devourer A. This is specifically a persist-snapshot test — a
/// single-clear design (clearing the snapshot in `sacrifice.rs`) would let B
/// re-capture a fresh pool that includes A, and this test would fail.
#[test]
fn two_devourers_cannot_eat_each_other() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    // Two pre-existing creatures: A eats one, leaving the other as B's only
    // legal victim — so B's prompt is non-empty and its pool is inspectable.
    let pre_x = make_creature(&mut state, 11, "Pre-X", Zone::Battlefield);
    let pre_y = make_creature(&mut state, 12, "Pre-Y", Zone::Battlefield);

    let devourer_a = make_devourer_in_exile(&mut state, 21, "Devourer A", 1);
    let devourer_b = make_devourer_in_exile(&mut state, 22, "Devourer B", 1);

    let ability = ResolvedAbility::new(
        Effect::ChangeZoneAll {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            origin: Some(Zone::Exile),
            destination: Zone::Battlefield,
            target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            enters_under: None,
            enter_tapped: engine::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            library_position: None,
            library_shuffle: Default::default(),
            random_order: false,
            host_restriction: None,
        },
        vec![],
        ObjectId(100),
        PlayerId(0),
    );

    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

    // Devourer A's prompt appears first.
    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
        panic!(
            "expected devourer A's sacrifice EffectZoneChoice, got {:?}",
            state.waiting_for
        );
    };
    assert!(
        cards.contains(&pre_x) && cards.contains(&pre_y),
        "A's pool must include both pre-existing creatures; pool={cards:?}"
    );
    assert!(
        !cards.contains(&devourer_a) && !cards.contains(&devourer_b),
        "CR 614.13a: A cannot devour itself or co-entering B; pool={cards:?}"
    );

    // A eats Pre-X.
    apply_as_current(&mut state, GameAction::SelectCards { cards: vec![pre_x] })
        .expect("A devours Pre-X");

    assert_eq!(
        state.objects[&pre_x].zone,
        Zone::Graveyard,
        "Pre-X was sacrificed by devourer A"
    );

    // Devourer B's prompt must now appear (resume works, no clobber/deadlock).
    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
        panic!(
            "expected devourer B's sacrifice EffectZoneChoice after A resolves, got {:?}",
            state.waiting_for
        );
    };
    assert!(
        cards.contains(&pre_y),
        "B's pool must still include the surviving pre-existing creature; pool={cards:?}"
    );
    assert!(
        !cards.contains(&devourer_a),
        "CR 614.12a/614.13a: devourer B cannot devour co-entering devourer A; pool={cards:?}"
    );
    assert!(
        !cards.contains(&devourer_b),
        "CR 614.13a: devourer B cannot devour itself; pool={cards:?}"
    );
    assert!(
        !cards.contains(&pre_x),
        "Pre-X already left the battlefield (eaten by A); pool={cards:?}"
    );

    // B declines; both devourers survive on the battlefield.
    apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] })
        .expect("B declines its sacrifice");

    assert_eq!(state.objects[&devourer_a].zone, Zone::Battlefield);
    assert_eq!(state.objects[&devourer_b].zone, Zone::Battlefield);
}

/// CR 614.13a (snapshot lifetime): the pre-entry Devour snapshot must not leak
/// past the entry event that captured it. A *single-target* `Effect::ChangeZone`
/// of ONE devourer flows through the single-pick branch in `change_zone::resolve`
/// (not the mass loop), pausing on its as-enters Devour sacrifice and resuming
/// via the deferred counter-pause `EffectResolved`. If the snapshot isn't cleared
/// on that resume, it stays `Some` and wrongly shrinks the eligible pool of the
/// NEXT, unrelated `Effect::Sacrifice` in the same resolution chain.
///
/// MUST FAIL without the single-pick resume clear: the later sacrifice's pool
/// collapses to the stale snapshot `{preexisting}` (count 1 ≤ pool 1 → the
/// mandatory-all fast-path silently sacrifices the pre-existing creature with no
/// prompt, excluding the devourer and the freshly-created creature entirely).
/// PASSES with the clear: the snapshot is `None`, so the later sacrifice sees the
/// FULL controller pool and surfaces a prompt over all of it.
#[test]
fn single_pick_devour_does_not_leak_snapshot_to_later_sacrifice() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);

    // One pre-existing creature on the battlefield — the devourer's only legal
    // victim and (if the snapshot leaks) the only survivor of the later pool.
    let preexisting = make_creature(&mut state, 10, "Pre-Existing Bear", Zone::Battlefield);

    // A single devourer waiting in Exile; nothing else is in Exile, so the
    // untargeted `ChangeZone { Exile -> Battlefield, creature you control }`
    // scan resolves to exactly ONE eligible object and takes the single-pick
    // (single-eligible) branch in `change_zone::resolve`.
    let devourer = make_devourer_in_exile(&mut state, 20, "Devourer", 1);

    let change_zone = ResolvedAbility::new(
        Effect::ChangeZone {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Exile),
            destination: Zone::Battlefield,
            target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: engine::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
        vec![],
        ObjectId(100),
        PlayerId(0),
    );

    let mut events = Vec::new();
    resolve(&mut state, &change_zone, &mut events).unwrap();

    // The single-pick entry paused on the devourer's as-enters sacrifice prompt;
    // its pool is the snapshot-constrained pre-entry pool {preexisting}.
    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
        panic!(
            "expected the devourer's single-pick as-enters sacrifice EffectZoneChoice, got {:?}",
            state.waiting_for
        );
    };
    assert!(
        cards.contains(&preexisting) && !cards.contains(&devourer),
        "devourer's own pool = pre-entry snapshot (excludes itself); pool={cards:?}"
    );

    // Decline the as-enters sacrifice (min 0). The deferred counter-pause
    // `EffectResolved` drains on this resume — and, with the fix, the snapshot
    // clear drains alongside it.
    apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] })
        .expect("decline the devour sacrifice");
    assert_eq!(
        state.objects[&devourer].zone,
        Zone::Battlefield,
        "the devourer finished entering the battlefield"
    );

    // Now create a fresh creature and run an UNRELATED sacrifice in a fresh
    // resolution. With the snapshot cleared, the eligible pool is the controller's
    // FULL creature set; if it leaked, the pool would be the stale {preexisting}.
    let fresh = make_creature(&mut state, 30, "Fresh Beast", Zone::Battlefield);

    let unrelated_sacrifice = ResolvedAbility::new(
        Effect::Sacrifice {
            target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            count: QuantityExpr::Fixed { value: 1 }.into(),
            min_count: 1,
        },
        vec![],
        ObjectId(101),
        PlayerId(0),
    );

    let mut events2 = Vec::new();
    sacrifice::resolve(&mut state, &unrelated_sacrifice, &mut events2).unwrap();

    // count 1 < 3 eligible → the sacrifice surfaces a choice over the FULL pool.
    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
        panic!(
            "snapshot leaked: the unrelated sacrifice auto-resolved over a shrunk \
             pool instead of prompting over the full pool; got {:?}",
            state.waiting_for
        );
    };
    assert!(
        cards.contains(&devourer) && cards.contains(&preexisting) && cards.contains(&fresh),
        "CR 614.13a: a stale Devour snapshot must not constrain a later, unrelated \
         sacrifice — pool must be the FULL controller creature set; pool={cards:?}"
    );
}

// Full printed Oracle text from data/mtgjson/AtomicCards.json.
const TWILIGHTS_CALL: &str = "You may cast this spell as though it had flash if you pay {2} \
more to cast it. (You may cast it any time you could cast an instant.)\nEach player returns \
all creature cards from their graveyard to the battlefield.";
const THUNDER_THRASH_ELDER: &str = "Devour 3 (As this creature enters, you may sacrifice any \
number of creatures. It enters with three times that many +1/+1 counters on it.)";
const PHYREXIAN_CENSOR: &str = "Each player can't cast more than one non-Phyrexian spell \
each turn.\nNon-Phyrexian creatures enter tapped.";
const RISE_OF_THE_DARK_REALMS: &str =
    "Put all creature cards from all graveyards onto the battlefield under your control.";

fn add_elder(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_graveyard(player, "Thunder-Thrash Elder", 1, 1)
        .from_oracle_text_with_keywords(&["Devour"], THUNDER_THRASH_ELDER)
        .with_subtypes(vec!["Lizard", "Warrior"])
        .id()
}

fn cast_reanimation(scenario: GameScenario, name: &str, oracle: &str) -> GameRunner {
    let mut scenario = scenario;
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast reanimation from hand");
    advance_reanimation(&mut runner);
    runner
}

fn advance_reanimation(runner: &mut GameRunner) {
    for _ in 0..12 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().stack.is_empty()
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("resolve spell");
    }
    panic!("reanimation did not reach its next choice");
}

/// CR 101.4c + CR 616.1: the staged population's sweep consults both
/// devourers' entries before any prompt, so P0 holds both Censor/Devour
/// ordering decisions and first chooses which to make. `announced` is the
/// population's announcement order; making them in that order keeps the
/// original sequence.
fn order_entry_decisions(runner: &mut GameRunner, announced: [ObjectId; 2]) {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: announced.to_vec(),
        },
        "P0 holds one entry-ordering decision per devourer"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![announced[0]],
        })
        .expect("P0 makes the first announced devourer's decision first");
}

fn apply_censor_first(runner: &mut GameRunner) {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected entry ordering, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_name == "Phyrexian Censor")
        .expect("Censor is an applicable entry replacement");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("apply Censor before Devour");
}

fn devour_pool(runner: &GameRunner, expected_player: PlayerId) -> Vec<ObjectId> {
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("expected Devour, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, expected_player);
    cards.clone()
}

fn select_devour(runner: &mut GameRunner, cards: Vec<ObjectId>) {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("answer Devour");
    advance_reanimation(runner);
}

fn elder_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn assert_reanimation_settled(runner: &GameRunner) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
    assert!(runner.state().pending_replacement.is_none());
    // The transient anchor is retired at the action boundary, not checked for
    // leaks. In-action routing is witnessed by
    // twilights_call_two_devourers_one_fodder_keeps_producer_tail_below_batch
    // (prompt order P0, P0, P1), not by a post-action None assertion.
}

// CR 614.13a + CR 616.1: retained member drains share the pre-entry population,
// even when both replacement-ordering choices happen before either delivery.
#[test]
fn twilights_call_two_devourers_under_censor_each_order_then_devour() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P1, "Phyrexian Censor", 3, 3, PHYREXIAN_CENSOR)
        .with_subtypes(vec!["Phyrexian", "Wizard"]);
    let a = add_elder(&mut scenario, P0);
    let b = add_elder(&mut scenario, P0);
    let f1 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let f2 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = cast_reanimation(scenario, "Twilight's Call", TWILIGHTS_CALL);
    order_entry_decisions(&mut runner, [a, b]);
    apply_censor_first(&mut runner);
    apply_censor_first(&mut runner);
    assert_eq!(devour_pool(&runner, P0), vec![f1, f2]);
    select_devour(&mut runner, vec![f1]);
    assert_eq!(devour_pool(&runner, P0), vec![f2]);
    select_devour(&mut runner, vec![f2]);
    for id in [a, b] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert!(runner.state().objects[&id].tapped);
        assert_eq!(elder_counters(&runner, id), 3);
    }
    for id in [f1, f2] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_reanimation_settled(&runner);
}

// CR 608.2c: the next player's iteration cannot overtake P0's second entrant.
#[test]
fn twilights_call_two_devourers_one_fodder_keeps_producer_tail_below_batch() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = add_elder(&mut scenario, P0);
    let b = add_elder(&mut scenario, P0);
    let c = add_elder(&mut scenario, P1);
    let f = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let g = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = cast_reanimation(scenario, "Twilight's Call", TWILIGHTS_CALL);
    let mut players = Vec::new();
    let mut pools = Vec::new();
    let mut p0_choices = [vec![], vec![f]].into_iter();
    for _ in 0..3 {
        let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
            break;
        };
        let player = *player;
        players.push(player);
        pools.push(cards.clone());
        let choice = if player == P0 {
            p0_choices.next().expect("at most two P0 Devour prompts")
        } else {
            assert_eq!(player, P1);
            vec![g]
        };
        select_devour(&mut runner, choice);
    }
    assert_eq!(players, vec![P0, P0, P1]);
    assert_eq!(pools, vec![vec![f], vec![f], vec![g]]);
    assert_eq!(elder_counters(&runner, a), 0);
    assert_eq!(elder_counters(&runner, b), 3);
    assert_eq!(elder_counters(&runner, c), 3);
    for id in [a, b, c] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    for id in [f, g] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_reanimation_settled(&runner);
}

// CR 614.13a: the second retained drain must not recapture the first entrant.
#[test]
fn twilights_call_two_devourers_empty_pool_cannot_offer_each_other() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = add_elder(&mut scenario, P0);
    let b = add_elder(&mut scenario, P0);
    let runner = cast_reanimation(scenario, "Twilight's Call", TWILIGHTS_CALL);
    for id in [a, b] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert_eq!(elder_counters(&runner, id), 0);
    }
    assert_reanimation_settled(&runner);
}

// CR 702.82a + CR 608.2c: two simultaneously reanimated devourers share one
// fodder; the pool and prompt-order assertions below witness the producer's
// continuation order.
#[test]
fn rise_two_devourers_one_fodder() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = add_elder(&mut scenario, P0);
    let b = add_elder(&mut scenario, P0);
    let f = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = cast_reanimation(scenario, "Rise of the Dark Realms", RISE_OF_THE_DARK_REALMS);
    assert_eq!(devour_pool(&runner, P0), vec![f]);
    select_devour(&mut runner, vec![]);
    assert_eq!(devour_pool(&runner, P0), vec![f]);
    select_devour(&mut runner, vec![f]);
    assert_eq!(elder_counters(&runner, a), 0);
    assert_eq!(elder_counters(&runner, b), 3);
    for id in [a, b] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_eq!(runner.state().objects[&f].zone, Zone::Graveyard);
    assert_reanimation_settled(&runner);
}

#[test]
fn rise_two_devourers_under_censor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P1, "Phyrexian Censor", 3, 3, PHYREXIAN_CENSOR)
        .with_subtypes(vec!["Phyrexian", "Wizard"]);
    let a = add_elder(&mut scenario, P0);
    let b = add_elder(&mut scenario, P0);
    let f1 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let f2 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = cast_reanimation(scenario, "Rise of the Dark Realms", RISE_OF_THE_DARK_REALMS);
    order_entry_decisions(&mut runner, [a, b]);
    apply_censor_first(&mut runner);
    apply_censor_first(&mut runner);
    assert_eq!(devour_pool(&runner, P0), vec![f1, f2]);
    select_devour(&mut runner, vec![f1]);
    assert_eq!(devour_pool(&runner, P0), vec![f2]);
    select_devour(&mut runner, vec![f2]);
    for id in [a, b] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert!(runner.state().objects[&id].tapped);
        assert_eq!(elder_counters(&runner, id), 3);
    }
    for id in [f1, f2] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_reanimation_settled(&runner);
}

const EGG: &str = "Evolve (Whenever a creature you control enters, if that creature has greater power or toughness than this creature, put a +1/+1 counter on this creature.)\nWhen this creature dies, you may discover X, where X is its toughness.";
const REX: &str = "Devour 3 (As this creature enters, you may sacrifice any number of creatures. It enters with three times that many +1/+1 counters on it.)\nWhenever this creature attacks, it deals damage equal to its power to up to one other target creature. Excess damage is dealt to that creature's controller instead.";
const SUNFRILL: &str = "Whenever this creature attacks, you may have it become a copy of another target Dinosaur you control, except its name is Sunfrill Imitator and it has this ability.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Victims {
    Bears,
    Egg,
    Both,
    Neither,
    EggThenMarket,
    TwoDevourers,
}

/// Observe each stack object once even across repeated priority passes.
fn record_zone_triggers(
    runner: &GameRunner,
    seen: &mut std::collections::HashMap<ObjectId, (ObjectId, ObjectId, Zone)>,
) {
    use engine::types::{events::GameEvent, game_state::StackEntryKind};
    for entry in &runner.state().stack {
        if let StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::ZoneChanged { object_id, to, .. }),
            ..
        } = &entry.kind
        {
            seen.insert(entry.id, (entry.source_id, *object_id, *to));
        }
    }
}

fn gishath_entries(co_eggs: usize, reverse: bool, victims: Victims, accept: bool) {
    use engine::game::{combat::AttackTarget, scenario_db::GameScenarioDbExt};
    use engine::types::{actions::CastChoice, game_state::CastOfferKind};
    let db = crate::support::shared_card_db().unwrap();
    let mut scenario = GameScenario::new_n_player(4, 11671);
    scenario.at_phase(Phase::PreCombatMain);
    let market = scenario
        .add_land_from_oracle(
            P0,
            "High Market",
            "{T}: Add {C}.\n{T}, Sacrifice a creature: You gain 1 life.",
        )
        .id();
    let gishath = scenario.add_creature(P0,"Gishath, Sun's Avatar",7,6)
        .from_oracle_text_with_keywords(&["Vigilance","Trample","Haste"],"Vigilance, trample, haste\nWhenever Gishath deals combat damage to a player, reveal that many cards from the top of your library. Put any number of Dinosaur creature cards from among them onto the battlefield and the rest on the bottom of your library in a random order.").id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let opponent = scenario
        .add_creature(P1, "Dinosaur Egg", 0, 3)
        .from_oracle_text_with_keywords(&["Evolve"], EGG)
        .id();
    let eggs: Vec<_> = (0..co_eggs.max(1))
        .map(|_| {
            let mut card = if co_eggs == 0 {
                scenario.add_creature(P0, "Dinosaur Egg", 0, 3)
            } else {
                scenario.add_creature_to_library_top(P0, "Dinosaur Egg", 0, 3)
            };
            card.with_subtypes(vec!["Dinosaur", "Egg"])
                .from_oracle_text_with_keywords(&["Evolve"], EGG)
                .id()
        })
        .collect();
    let egg = eggs[0];
    if co_eggs == 0 {
        scenario.with_counter(egg, CounterType::Plus1Plus1, 1);
    }
    let rexes: Vec<_> = (0..if victims == Victims::TwoDevourers {
        2
    } else {
        1
    })
        .map(|_| {
            scenario
                .add_creature_to_library_top(P0, "Ravenous Tyrannosaurus", 6, 6)
                .with_subtypes(vec!["Dinosaur"])
                .from_oracle_text_with_keywords(&["Devour"], REX)
                .id()
        })
        .collect();
    let sun = scenario
        .add_creature_to_library_top(P0, "Sunfrill Imitator", 3, 3)
        .with_subtypes(vec!["Dinosaur"])
        .from_oracle_text(SUNFRILL)
        .id();
    let mut picks = if co_eggs > 0 { eggs.clone() } else { vec![] };
    picks.extend_from_slice(&rexes);
    picks.push(sun);
    if reverse {
        picks.reverse();
    }
    // The one-Egg case pauses in the middle; the two-Egg orders put
    // Devour on opposite ends of the kept group's delivery.
    if co_eggs == 2 {
        picks.retain(|id| *id != rexes[0]);
        if reverse {
            picks.push(rexes[0]);
        } else {
            picks.insert(0, rexes[0]);
        }
    }
    let mut revealed = picks.clone();
    while revealed.len() < 7 {
        revealed.push(scenario.add_real_card(P0, "Forest", Zone::Library, db));
    }
    let hit = scenario.add_real_card(P0, "Hill Giant", Zone::Library, db);
    for seat in [P0, P1, PlayerId(2), PlayerId(3)] {
        for _ in 0..5 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    // The seven revealed cards precede the MV 4 discover hit; the rest action shuffles only the unkept cards.
    let library = &mut runner.state_mut().players[0].library;
    library.retain(|id| !revealed.contains(id) && *id != hit);
    for id in revealed.iter().chain([&hit]).rev() {
        library.insert(0, *id);
    }
    let mut triggers = std::collections::HashMap::new();
    let mut prompts = 0;
    let mut offers = Vec::new();
    let mut optionals = 0;
    let mut dug = false;
    let mut activated = false;
    for _ in 0..260 {
        record_zone_triggers(&runner, &mut triggers);
        let state = runner.state();
        if state.active_player == P1 && state.phase == Phase::PreCombatMain {
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { player }
                if victims == Victims::EggThenMarket
                    && !activated
                    && *player == P0
                    && state.phase == Phase::PostCombatMain
                    && state.stack.is_empty() =>
            {
                assert_eq!(elder_counters(&runner, egg), 3);
                activated = true;
                GameAction::ActivateAbility {
                    source_id: market,
                    ability_index: 1,
                    payment_mode: CastPaymentMode::Auto,
                }
            }
            WaitingFor::PayCost { .. } => GameAction::SelectCards { cards: vec![egg] },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![(gishath, AttackTarget::Player(P1))],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::DigChoice {
                cards,
                selectable_cards,
                ..
            } => {
                assert!(!dug);
                dug = true;
                assert_eq!(cards, &revealed);
                assert_eq!(selectable_cards.len(), picks.len());
                assert!(picks.iter().all(|id| selectable_cards.contains(id)));
                GameAction::SelectCards {
                    cards: picks.clone(),
                }
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(picks.iter().all(|id| !cards.contains(id)));
                assert_eq!(cards.contains(&bears), prompts == 0);
                let chosen = match victims {
                    Victims::Both => vec![bears, egg],
                    Victims::Egg => vec![egg],
                    Victims::Neither => vec![],
                    Victims::TwoDevourers if prompts == 1 => vec![egg],
                    _ => vec![bears],
                };
                assert!(chosen.iter().all(|id| cards.contains(id)));
                if prompts == 1 || (co_eggs == 1 && !reverse) {
                    let group = gishath_batch(state);
                    assert_eq!(group.first_unobserved_entry_ordinal, 0);
                    assert!(!group.all_origin_occurrences.is_empty());
                    let wire = serde_json::to_vec(state).unwrap();
                    *runner.state_mut() = serde_json::from_slice(&wire).unwrap();
                    assert_eq!(
                        gishath_batch(runner.state()).first_unobserved_entry_ordinal,
                        0
                    );
                }
                prompts += 1;
                GameAction::SelectCards { cards: chosen }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::OptionalEffectChoice { source_id, .. } => {
                assert_eq!(*source_id, egg);
                optionals += 1;
                GameAction::DecideOptionalEffect { accept }
            }
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::Discover {
                        hit_card,
                        discover_value,
                        ..
                    },
                ..
            } => {
                assert_eq!(*hit_card, hit);
                offers.push(*discover_value);
                GameAction::DiscoverChoice {
                    choice: CastChoice::Decline,
                }
            }
            other => panic!("unexpected choice {other:?}"),
        };
        runner.act(action).unwrap();
    }
    assert_eq!(
        (runner.state().active_player, runner.state().phase),
        (P1, Phase::PreCombatMain)
    );
    assert!(dug);
    assert_eq!(prompts, rexes.len());
    let ate_egg = matches!(
        victims,
        Victims::Both | Victims::Egg | Victims::TwoDevourers
    );
    let died = ate_egg || victims == Victims::EggThenMarket;
    let state = runner.state();
    for id in &rexes {
        assert_eq!(state.objects[id].zone, Zone::Battlefield);
        assert_eq!(
            elder_counters(&runner, *id),
            match victims {
                Victims::Both => 6,
                Victims::Neither => 0,
                _ => 3,
            }
        );
    }
    assert_eq!(state.objects[&sun].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&bears].zone,
        if matches!(victims, Victims::Neither | Victims::Egg) {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        }
    );
    let mut expected = Vec::new();
    if !ate_egg {
        for id in &eggs {
            for subject in [rexes[0], sun] {
                expected.push((*id, subject, Zone::Battlefield));
            }
            if !died {
                assert_eq!(
                    elder_counters(&runner, *id),
                    if co_eggs == 0 { 3 } else { 2 }
                );
            }
        }
    }
    if died {
        expected.push((egg, egg, Zone::Graveyard));
    }
    let observed: Vec<_> = triggers
        .values()
        .filter(|(id, _, _)| eggs.contains(id) || *id == opponent)
        .copied()
        .collect();
    assert_eq!(observed.len(), expected.len(), "{observed:?}");
    for witness in expected {
        assert!(
            observed.contains(&witness),
            "{witness:?} missing from {observed:?}"
        );
    }
    assert_eq!(optionals, usize::from(died));
    let value = if activated { 6 } else { 4 };
    assert_eq!(offers, if died && accept { vec![value] } else { vec![] });
    assert_eq!(
        state.objects[&hit].zone,
        if died && accept {
            Zone::Hand
        } else {
            Zone::Library
        }
    );
}

#[test]
fn gishath_evolve_observes_all_co_entrants() {
    for reverse in [false, true] {
        for eggs in [1, 2] {
            gishath_entries(eggs, reverse, Victims::Bears, true);
        }
    }
}

fn gishath_batch(state: &GameState) -> &engine::types::game_state::LogicalZoneChangeGroup {
    state
        .resolution_stack
        .iter()
        .find_map(|frame| match frame {
            engine::types::resolution::ResolutionFrame::BatchDelivery(batch) => {
                Some(&batch.logical_zone_change_group)
            }
            _ => None,
        })
        .expect("Gishath's kept pile is parked beneath the Devour choice")
}

/// Captured on aa954b48bc after Gishath hit P1 for seven and chose Sunfrill, Rex, Rex.
/// Regeneration must gzip the trusted capture with -9 -n.
#[test]
fn gishath_v20_entry_prefix_survives_a_second_devour_pause() {
    use engine::database::card_db::CardDatabase;
    use engine::game::{
        install_card_db, rehydrate_game_from_card_db_with_finalization,
        CardDbRehydrationFinalization,
    };
    use engine::types::{
        events::GameEvent,
        game_state::{
            PersistedGameState, PersistedRestoreFinalization, StackEntryKind, ZoneChangeRecord,
        },
    };
    use std::{path::Path, sync::Arc};

    const BEAR: ObjectId = ObjectId(3);
    const EGG: ObjectId = ObjectId(4);
    const REX1: ObjectId = ObjectId(5);
    const SUN: ObjectId = ObjectId(6);
    const REX2: ObjectId = ObjectId(7);
    const ENTRANTS: [ObjectId; 3] = [SUN, REX1, REX2];
    fn entry(event: &GameEvent) -> &ZoneChangeRecord {
        let GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Library),
            to: Zone::Battlefield,
            record,
        } = event
        else {
            panic!("expected a kept dinosaur's entry");
        };
        assert_eq!(*object_id, record.object_id);
        assert_eq!(record.entered_incarnation, Some(1));
        record
    }
    let db = Arc::new(
        CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gishath_devour_cards.json"),
        )
        .unwrap(),
    );
    let restore = |archive: PersistedGameState| {
        let state = archive
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .unwrap()
            .finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    &db,
                    CardDbRehydrationFinalization::Defer,
                );
                install_card_db(state, Arc::clone(&db));
                state.rehydrate_rng();
                Ok(())
            })
            .unwrap();
        GameRunner::from_state(state)
    };
    let compressed = include_bytes!("../fixtures/gishath_devour_v20.json.gz");
    let historical: serde_json::Value =
        serde_json::from_reader(flate2::read::GzDecoder::new(&compressed[..])).unwrap();
    assert_eq!(historical["state"]["resolution_state_version"], 20);
    let old_group =
        &historical["state"]["resolution_frames"]["frames"][0]["data"]["logical_zone_change_group"];
    assert!(old_group.is_object() && old_group.get("first_unobserved_entry_ordinal").is_none());
    for sacrifice in [false, true] {
        let mut runner = restore(serde_json::from_value(historical.clone()).unwrap());
        assert_eq!(devour_pool(&runner, P0), [ObjectId(2), BEAR, EGG]);
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::EffectZoneChoice { source_id, .. } if *source_id == REX1)
        );
        let group = gishath_batch(runner.state());
        let group_id = group.logical_group_id;
        assert_eq!(group.first_unobserved_entry_ordinal, 1);
        assert_eq!(group.all_origin_occurrences.len(), 1);
        let sun_record = entry(&group.all_origin_occurrences[0].event).clone();
        assert_eq!(
            (sun_record.object_id, sun_record.turn_zone_change_index),
            (SUN, 4)
        );
        let queued = runner.state().deferred_triggers.clone();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].pending.source_id, EGG);
        assert_eq!(
            entry(queued[0].pending.trigger_event.as_ref().unwrap()),
            &sun_record
        );
        runner
            .act(GameAction::SelectCards {
                cards: if sacrifice { vec![BEAR] } else { vec![] },
            })
            .unwrap();
        let pool = devour_pool(&runner, P0);
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::EffectZoneChoice { source_id, .. } if *source_id == REX2)
        );
        assert_eq!(pool.contains(&BEAR), !sacrifice);
        assert!(pool.contains(&EGG) && ENTRANTS.iter().all(|id| !pool.contains(id)));
        let archive =
            serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
        assert_eq!(
            archive["state"]["resolution_state_version"],
            engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION
        );
        let reloaded = restore(serde_json::from_value(archive).unwrap());
        for mut runner in [runner, reloaded] {
            let state = runner.state();
            assert_eq!(devour_pool(&runner, P0), pool);
            let group = gishath_batch(state);
            assert_eq!(group.logical_group_id, group_id);
            assert_eq!(group.first_unobserved_entry_ordinal, 1);
            assert_eq!(group.all_origin_occurrences.len(), 2);
            assert_eq!(
                entry(&group.all_origin_occurrences[1].event).object_id,
                REX1
            );
            assert_eq!(state.deferred_triggers, queued);
            assert_eq!(elder_counters(&runner, REX1), if sacrifice { 3 } else { 0 });
            assert_eq!(
                state.objects[&BEAR].zone,
                if sacrifice {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
            runner
                .act(GameAction::SelectCards { cards: vec![] })
                .unwrap();
            let state = runner.state();
            assert!(
                matches!(&state.waiting_for, WaitingFor::OrderTriggers { triggers, .. } if triggers.len() == 3)
            );
            let contexts = &state.pending_trigger_order.as_ref().unwrap().groups[0].triggers;
            let records: Vec<_> = contexts
                .iter()
                .map(|ctx| {
                    assert_eq!(ctx.pending.source_id, EGG);
                    let record = entry(ctx.pending.trigger_event.as_ref().unwrap());
                    let row = &state.zone_changes_this_turn[record.turn_zone_change_index];
                    assert_eq!(row.object_id, record.object_id);
                    assert_eq!(row.from_zone, record.from_zone);
                    assert_eq!(row.to_zone, record.to_zone);
                    assert_eq!(row.recorded_turn_number, record.recorded_turn_number);
                    assert_eq!(row.entered_incarnation, record.entered_incarnation);
                    assert_eq!(row.co_entered, record.co_entered);
                    assert_eq!(
                        record.co_entered,
                        ENTRANTS
                            .iter()
                            .copied()
                            .filter(|id| *id != record.object_id)
                            .collect::<Vec<_>>()
                    );
                    if record.object_id == SUN {
                        let mut original = record.clone();
                        original.co_entered.clear();
                        assert_eq!(original, sun_record);
                    }
                    record.clone()
                })
                .collect();
            // Stack placement is bottom first. Resolve the 3/3 Sunfrill before
            // either Rex, while it still has greater power than the Egg.
            let order: Vec<_> = [REX2, REX1, SUN]
                .iter()
                .map(|id| {
                    records
                        .iter()
                        .position(|record| record.object_id == *id)
                        .unwrap()
                })
                .collect();
            runner
                .act(GameAction::OrderTriggers {
                    order: order.clone(),
                })
                .unwrap();
            let stack = &runner.state().stack;
            assert_eq!(stack.len(), 3);
            for (item, index) in stack.iter().zip(order) {
                assert_eq!(item.source_id, EGG);
                let StackEntryKind::TriggeredAbility {
                    trigger_event: Some(event),
                    ..
                } = &item.kind
                else {
                    panic!("expected Evolve on the stack")
                };
                assert_eq!(entry(event), &records[index]);
            }
            for _ in 0..100 {
                if (runner.state().active_player, runner.state().phase)
                    == (P1, Phase::PreCombatMain)
                {
                    break;
                }
                runner.act(GameAction::PassPriority).unwrap();
            }
            assert_eq!(
                (runner.state().active_player, runner.state().phase),
                (P1, Phase::PreCombatMain)
            );
            assert_eq!(elder_counters(&runner, EGG), 4);
            assert_eq!(elder_counters(&runner, REX1), if sacrifice { 3 } else { 0 });
            assert_eq!(elder_counters(&runner, REX2), 0);
        }
    }
}

#[test]
fn gishath_devour_observes_the_sacrificed_egg_before_joint_entry() {
    for reverse in [false, true] {
        for victims in [Victims::Egg, Victims::Bears, Victims::TwoDevourers] {
            gishath_entries(0, reverse, victims, true);
        }
    }
    for victims in [Victims::Both, Victims::Neither, Victims::EggThenMarket] {
        gishath_entries(0, false, victims, true);
    }
    gishath_entries(0, true, Victims::Egg, false);
}

#[derive(Clone, Copy)]
enum ReanimatedPair {
    WardenGiant,
    WardenDevour,
    DevourKonrad,
    EggDevour,
    SacrificeWitness,
}

#[test]
fn reanimation_separates_graveyard_lookbacks_entry_and_sacrifice_observers() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::events::GameEvent;
    let db = crate::support::shared_card_db().unwrap();
    for pair in [
        ReanimatedPair::WardenGiant,
        ReanimatedPair::WardenDevour,
        ReanimatedPair::DevourKonrad,
        ReanimatedPair::EggDevour,
        ReanimatedPair::SacrificeWitness,
    ] {
        let mut observer_first = Vec::new();
        for reverse in [false, true] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let konrad = s.add_real_card(P0, "Syr Konrad, the Grim", Zone::Battlefield, db);
            let beetle_text="Whenever a player sacrifices a creature, you may put a +1/+1 counter on this creature.";
            let watchers = matches!(pair, ReanimatedPair::SacrificeWitness).then(|| {
                let beetle = s
                    .add_creature_from_oracle(P1, "Mortician Beetle", 1, 1, beetle_text)
                    .id();
                let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
                (beetle, bears)
            });
            let mut add = |observer| {
                if observer {
                    match pair {
                        ReanimatedPair::EggDevour => s
                            .add_creature_to_graveyard(P0, "Dinosaur Egg", 0, 3)
                            .from_oracle_text_with_keywords(&["Evolve"], EGG)
                            .id(),
                        ReanimatedPair::SacrificeWitness => s
                            .add_creature_to_graveyard(P0, "Mortician Beetle", 1, 1)
                            .from_oracle_text(beetle_text)
                            .id(),
                        _ => s.add_real_card(P0, "Soul Warden", Zone::Graveyard, db),
                    }
                } else if matches!(pair, ReanimatedPair::WardenGiant) {
                    s.add_real_card(P0, "Hill Giant", Zone::Graveyard, db)
                } else {
                    s.add_creature_to_graveyard(P0, "Ravenous Tyrannosaurus", 6, 6)
                        .from_oracle_text_with_keywords(&["Devour"], REX)
                        .id()
                }
            };
            let (observer, other) = if reverse {
                let other = add(false);
                (add(true), other)
            } else {
                (add(true), add(false))
            };
            let spell = s
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Rise of the Dark Realms",
                    false,
                    RISE_OF_THE_DARK_REALMS,
                )
                .id();
            let mut r = s.build();
            let life = [r.state().players[0].life, r.state().players[1].life];
            r.cast(spell).commit();
            let mut seen = std::collections::HashMap::new();
            let mut arrivals = Vec::new();
            let mut sacrifices = 0;
            let mut beetle_prompts = 0;
            let mut departed = Vec::new();
            let devour_konrad = matches!(pair, ReanimatedPair::DevourKonrad);
            for _ in 0..90 {
                record_zone_triggers(&r, &mut seen);
                let action = match &r.state().waiting_for {
                    WaitingFor::Priority { .. } if r.state().stack.is_empty() => break,
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    },
                    WaitingFor::EffectZoneChoice { cards, .. } => {
                        assert!(cards.contains(&konrad));
                        assert!(!cards.contains(&observer) && !cards.contains(&other));
                        sacrifices += 1;
                        GameAction::SelectCards {
                            cards: if devour_konrad {
                                vec![konrad]
                            } else {
                                watchers.iter().map(|(_, bears)| *bears).collect()
                            },
                        }
                    }
                    WaitingFor::OptionalEffectChoice { source_id, .. } => {
                        assert_eq!(*source_id, watchers.unwrap().0);
                        beetle_prompts += 1;
                        GameAction::DecideOptionalEffect { accept: true }
                    }
                    other => panic!("unexpected {other:?}"),
                };
                for event in r.act(action).unwrap().events {
                    if let GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Battlefield),
                        to: Zone::Graveyard,
                        ..
                    } = &event
                    {
                        departed.push(*object_id);
                    }
                    if let GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Graveyard),
                        to: Zone::Battlefield,
                        record,
                    } = event
                    {
                        assert!(record.co_entered.contains(&if object_id == observer {
                            other
                        } else {
                            observer
                        }));
                        arrivals.push(object_id);
                    }
                }
            }
            assert_reanimation_settled(&r);
            assert_eq!(arrivals.len(), 2);
            observer_first.push(arrivals[0] == observer);
            assert!(arrivals.contains(&observer) && arrivals.contains(&other));
            assert_eq!(
                sacrifices,
                usize::from(!matches!(pair, ReanimatedPair::WardenGiant))
            );
            let mut expected = vec![
                (konrad, observer, Zone::Battlefield),
                (konrad, other, Zone::Battlefield),
            ];
            if devour_konrad {
                expected.clear();
                assert_eq!(departed, [konrad]);
                assert_eq!(elder_counters(&r, other), 3);
            } else if matches!(pair, ReanimatedPair::WardenDevour) {
                assert!(departed.is_empty());
                assert_eq!(elder_counters(&r, other), 0);
            }
            if let Some((beetle, bears)) = watchers {
                expected.push((konrad, bears, Zone::Graveyard));
                assert_eq!(beetle_prompts, 1);
                assert_eq!(elder_counters(&r, beetle), 1);
                assert_eq!(elder_counters(&r, observer), 0);
            } else {
                expected.push((observer, other, Zone::Battlefield));
            }
            assert_eq!(seen.len(), expected.len(), "{seen:?}");
            for item in expected {
                assert!(
                    seen.values().any(|v| *v == item),
                    "{item:?} missing from {seen:?}"
                );
            }
            let state = r.state();
            let warden = matches!(
                pair,
                ReanimatedPair::WardenDevour
                    | ReanimatedPair::DevourKonrad
                    | ReanimatedPair::WardenGiant
            );
            assert_eq!(state.players[0].life, life[0] + i32::from(warden));
            assert_eq!(
                state.players[1].life,
                life[1] - 2 * i32::from(!devour_konrad) - i32::from(watchers.is_some())
            );
            if matches!(pair, ReanimatedPair::EggDevour) {
                assert_eq!(elder_counters(&r, observer), 1);
            }
        }
        assert_ne!(
            observer_first[0], observer_first[1],
            "exercise both delivery orders"
        );
    }
}

#[test]
fn regrowth_landfall_observes_only_successful_returns() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::events::GameEvent;
    let db = crate::support::shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_real_card(P0, "Grafdigger's Cage", Zone::Battlefield, db);
    let grazer = s
        .add_creature_from_oracle(
            P0,
            "Grazing Gladehart",
            2,
            2,
            "Landfall — Whenever a land you control enters, you may gain 2 life.",
        )
        .id();
    let a = s.add_land_to_graveyard(P0, "Forest").id();
    let b = s.add_land_to_graveyard(P0, "Island").id();
    let c = s
        .add_creature_to_graveyard(P0, "Dryad Arbor", 1, 1)
        .as_land()
        .as_creature()
        .with_subtypes(vec!["Forest", "Dryad"])
        .id();
    let spell=s.add_spell_to_hand_from_oracle(P0,"Vengeful Regrowth",false,"Return up to three target land cards from your graveyard to the battlefield tapped. Create that many 4/2 green Plant Warrior creature tokens with reach.\nFlashback {6}{G}{G} (You may cast this card from your graveyard for its flashback cost. Then exile it.)").id();
    let mut r = s.build();
    let initial = r.state().players[0].life;
    let committed = r.cast(spell).target_objects(&[a, b, c]).commit();
    assert_eq!(
        committed
            .state()
            .stack
            .back()
            .unwrap()
            .ability()
            .unwrap()
            .targets,
        [a, b, c].map(engine::types::ability::TargetRef::Object)
    );
    let mut seen = std::collections::HashMap::new();
    let mut gains = 0;
    let mut arrivals = Vec::new();
    for _ in 0..40 {
        record_zone_triggers(&r, &mut seen);
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } if r.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::OptionalEffectChoice { source_id, .. } => {
                assert_eq!(*source_id, grazer);
                gains += 1;
                GameAction::DecideOptionalEffect { accept: true }
            }
            other => panic!("unexpected {other:?}"),
        };
        for event in r.act(action).unwrap().events {
            if let GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Graveyard),
                to: Zone::Battlefield,
                ..
            } = event
            {
                arrivals.push(object_id);
            }
        }
    }
    assert_reanimation_settled(&r);
    assert_eq!(arrivals.len(), 2);
    assert!(arrivals.contains(&a) && arrivals.contains(&b));
    for land in [a, b] {
        assert!(r.state().objects[&land].tapped);
        assert!(seen
            .values()
            .any(|v| *v == (grazer, land, Zone::Battlefield)));
    }
    assert_eq!(seen.len(), 2);
    assert_eq!(gains, 2);
    assert_eq!(r.state().players[0].life, initial + 4);
    assert_eq!(r.state().objects[&c].zone, Zone::Graveyard);
    assert_eq!(
        r.state()
            .battlefield
            .iter()
            .filter(|id| {
                let o = &r.state().objects[id];
                o.is_token
                    && ["Plant", "Warrior"]
                        .iter()
                        .all(|t| o.card_types.subtypes.iter().any(|s| s.as_str() == *t))
            })
            .count(),
        2
    );
}

struct JointReturn {
    arrivals: Vec<ObjectId>,
    triggers: std::collections::HashMap<ObjectId, (ObjectId, engine::types::events::GameEvent)>,
    events: Vec<engine::types::events::GameEvent>,
}

/// Drive one public mass-return spell and retain each stack object and its causing event.
fn settle_joint_return(
    runner: &mut GameRunner,
    spell: ObjectId,
    pair: [ObjectId; 2],
    mut choose: impl FnMut(&WaitingFor) -> GameAction,
) -> JointReturn {
    use engine::types::{events::GameEvent, game_state::StackEntryKind};
    runner.cast(spell).commit();
    let mut seen = std::collections::HashMap::new();
    let mut arrivals = Vec::new();
    let mut events = Vec::new();
    for _ in 0..70 {
        for item in &runner.state().stack {
            if let StackEntryKind::TriggeredAbility {
                trigger_event: Some(event),
                ..
            } = &item.kind
            {
                seen.insert(item.id, (item.source_id, event.clone()));
            }
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            wait => choose(wait),
        };
        for event in runner.act(action).unwrap().events {
            if let GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Graveyard),
                to: Zone::Battlefield,
                record,
            } = &event
            {
                let sibling = if *object_id == pair[0] {
                    pair[1]
                } else {
                    assert_eq!(*object_id, pair[1]);
                    pair[0]
                };
                assert!(record.co_entered.contains(&sibling));
                arrivals.push(*object_id);
            }
            events.push(event);
        }
    }
    assert_reanimation_settled(runner);
    assert_eq!(arrivals.len(), 2);
    assert!(pair.iter().all(|id| arrivals.contains(id)));
    JointReturn {
        arrivals,
        triggers: seen,
        events,
    }
}

#[test]
fn twilights_call_gives_fell_stinger_one_exploit_trigger() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::{ability::TargetRef, events::GameEvent};
    let db = crate::support::shared_card_db().unwrap();
    let mut stinger_first = Vec::new();
    for reverse in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let names = if reverse {
            ["Hill Giant", "Fell Stinger"]
        } else {
            ["Fell Stinger", "Hill Giant"]
        };
        let ids = names.map(|name| s.add_real_card(P0, name, Zone::Graveyard, db));
        let [stinger, giant] = if reverse { [ids[1], ids[0]] } else { ids };
        for name in ["Island", "Plains", "Swamp"] {
            s.add_card_to_library_top(P1, name);
        }
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Twilight's Call", false, TWILIGHTS_CALL)
            .id();
        let mut r = s.build();
        let prior_hand = r.state().players[1].hand.len();
        let life = r.life(P1);
        let mut accepted = 0;
        let JointReturn {
            arrivals,
            triggers: seen,
            events,
        } = settle_joint_return(&mut r, spell, ids, |wait| match wait {
            WaitingFor::OptionalEffectChoice { source_id, .. } => {
                assert_eq!(*source_id, stinger);
                accepted += 1;
                assert_eq!(accepted, 1, "only one Exploit prompt");
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(cards.contains(&giant));
                GameAction::SelectCards { cards: vec![giant] }
            }
            WaitingFor::TargetSelection { target_slots, .. }
            | WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                let target = if target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(giant))
                {
                    TargetRef::Object(giant)
                } else {
                    TargetRef::Player(P1)
                };
                assert!(target_slots[0].legal_targets.contains(&target));
                GameAction::SelectTargets {
                    targets: vec![target],
                }
            }
            other => panic!("unexpected {other:?}"),
        });
        stinger_first.push(arrivals[0] == stinger);
        assert_eq!(accepted, 1);
        assert_eq!(seen.len(), 2, "one Exploit and one payoff");
        assert_eq!(seen.values().filter(|(source,event)| *source == stinger && matches!(event, GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == stinger)).count(), 1);
        let exploited = |event: &GameEvent| matches!(event, GameEvent::CreatureExploited { exploiter, sacrificed, .. } if *exploiter == stinger && *sacrificed == giant);
        assert_eq!(events.iter().filter(|event| exploited(event)).count(), 1);
        assert_eq!(
            seen.values()
                .filter(|(source, event)| *source == stinger && exploited(event))
                .count(),
            1
        );
        assert_eq!(r.state().objects[&stinger].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&giant].zone, Zone::Graveyard);
        assert_eq!(r.state().players[1].hand.len(), prior_hand + 2);
        assert_eq!(r.life(P1), life - 2);
    }
    assert_ne!(stinger_first[0], stinger_first[1]);
}

#[test]
fn replenish_humility_preserves_resident_graveyard_lookback() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::events::GameEvent;
    let db = crate::support::shared_card_db().unwrap();
    let mut humility_first = Vec::new();
    for reverse in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let konrad = s.add_real_card(P0, "Syr Konrad, the Grim", Zone::Battlefield, db);
        let ids = [reverse, !reverse].map(|eidolon| if eidolon {
            s.add_creature_to_graveyard(P0, "Eidolon of Blossoms", 2, 2)
                .as_enchantment().as_creature()
                .from_oracle_text("Constellation — Whenever this creature or another enchantment you control enters, draw a card.").id()
        } else { s.add_real_card(P0, "Humility", Zone::Graveyard, db) });
        let [humility, eidolon] = if reverse { [ids[1], ids[0]] } else { ids };
        s.add_card_to_library_top(P0, "Forest");
        let spell = s.add_spell_to_hand_from_oracle(P0, "Replenish", false, "Return all enchantment cards from your graveyard to the battlefield. (Auras with nothing to enchant remain in your graveyard.)").id();
        let mut r = s.build();
        let life = r.life(P1);
        let JointReturn {
            arrivals,
            triggers: seen,
            ..
        } = settle_joint_return(&mut r, spell, ids, |wait| panic!("unexpected {wait:?}"));
        humility_first.push(arrivals[0] == humility);
        assert_eq!(seen.len(), 1);
        let (source, event) = seen.values().next().unwrap();
        assert_eq!(*source, konrad);
        assert!(
            matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Graveyard), to: Zone::Battlefield, .. } if *object_id == eidolon)
        );
        for id in [eidolon, konrad] {
            let obj = &r.state().objects[&id];
            assert_eq!(obj.zone, Zone::Battlefield);
            assert_eq!(
                (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
                (Some(1), Some(1))
            );
            assert!(obj.trigger_definitions.is_empty());
        }
        assert_eq!(r.state().objects[&humility].zone, Zone::Battlefield);
        assert_eq!(r.state().players[0].hand.len(), 0);
        assert_eq!(r.life(P1), life - 1);
    }
    assert_ne!(humility_first[0], humility_first[1]);
}

#[test]
fn rise_preserves_granted_oglor_departure_beside_returning_konrad() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::{actions::DebugAction, events::GameEvent};
    let db = crate::support::shared_card_db().unwrap();
    let mut bears_first = Vec::new();
    for reverse in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.add_real_card(P0, "Oglor, Devoted Assistant", Zone::Battlefield, db);
        let ids = [reverse, !reverse].map(|konrad| {
            if konrad {
                s.add_real_card(P0, "Syr Konrad, the Grim", Zone::Exile, db)
            } else {
                s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db)
            }
        });
        let bears = ids[usize::from(reverse)];
        let spell = s
            .add_spell_to_hand_from_oracle(
                P0,
                "Rise of the Dark Realms",
                false,
                RISE_OF_THE_DARK_REALMS,
            )
            .id();
        let mut r = s.build();
        r.state_mut().debug_mode = true;
        for id in ids {
            r.act(GameAction::Debug(DebugAction::MoveToZone {
                object_id: id,
                to_zone: Zone::Graveyard,
                library_position: None,
                simulate: true,
            }))
            .unwrap();
            r.advance_until_stack_empty();
        }
        assert_eq!(r.state().objects[&bears].base_trigger_definitions.len(), 1);
        let life = r.life(P1);
        let JointReturn {
            arrivals,
            triggers: seen,
            ..
        } = settle_joint_return(&mut r, spell, ids, |wait| panic!("unexpected {wait:?}"));
        bears_first.push(arrivals[0] == bears);
        assert_eq!(seen.len(), 1);
        let (source, event) = seen.values().next().unwrap();
        assert_eq!(*source, bears);
        assert!(
            matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Graveyard), .. } if *object_id == bears)
        );
        let tokens: Vec<_> = r
            .state()
            .objects
            .values()
            .filter(|o| o.is_token && o.zone == Zone::Battlefield)
            .collect();
        assert_eq!(tokens.len(), 1);
        assert!(tokens[0].tapped && tokens[0].card_types.subtypes.iter().any(|s| s == "Zombie"));
        assert_eq!(r.life(P1), life);
    }
    assert_ne!(bears_first[0], bears_first[1]);
}
