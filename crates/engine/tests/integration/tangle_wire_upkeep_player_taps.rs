//! phase-rs/phase#7902: "that player taps/untaps N ... they control" is chosen
//! by that player while the trigger resolves.
//!
//! Tangle Wire: "At the beginning of each player's upkeep, that player taps an
//! untapped artifact, creature, or land they control for each fade counter on
//! this artifact."
//!
//! CR 608.2d: the named player makes the choice on resolution. CR 115.10a:
//! nothing here says "target". CR 608.2h: the count is read once. CR 609.3: with
//! too few permanents, all of them are tapped.

use engine::ai_support::legal_actions;
use engine::database::synthesis::synthesize_planechase;
use engine::game::functioning_abilities::active_static_definitions;
use engine::game::object_reads::Reader;
use engine::game::planechase::{active_plane, chaos_ensues};
use engine::game::printed_cards::apply_card_face_to_object;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::process_triggers;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const TANGLE_WIRE: &str = "Fading 4 (This artifact enters with four fade counters on it. At the beginning of your upkeep, remove a fade counter from it. If you can't, sacrifice it.)\nAt the beginning of each player's upkeep, that player taps an untapped artifact, creature, or land they control for each fade counter on this artifact.";

const HOKORI: &str = "Lands don't untap during their controllers' untap steps.\nAt the beginning of each player's upkeep, that player untaps a land they control.";

const RISING_WATERS: &str = "Lands don't untap during their controllers' untap steps.\nAt the beginning of each player's upkeep, that player untaps a land they control.";

const CITADEL_SIEGE: &str = "As this enchantment enters, choose Khans or Dragons.\n• Khans — At the beginning of combat on your turn, put two +1/+1 counters on target creature you control.\n• Dragons — At the beginning of combat on each opponent's turn, tap target creature that player controls.";

const SHATTER: &str = "Destroy target artifact.";

/// A pre-existing Tangle Wire under P0. Scenario setup skips the
/// enters-with-counters step, so the fade counters are seeded.
fn add_wire(scenario: &mut GameScenario, fade_counters: u32) -> ObjectId {
    let wire = scenario
        .add_creature(P0, "Tangle Wire", 0, 0)
        .as_artifact()
        .from_oracle_text_with_keywords(&["Fading"], TANGLE_WIRE)
        .id();
    scenario.with_counter(wire, CounterType::Fade, fade_counters);
    wire
}

fn add_creatures(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_creature(player, "Bear", 2, 2).id())
        .collect()
}

fn add_lands(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_basic_land(player, ManaColor::Green))
        .collect()
}

fn begin_upkeep(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.turn_number = 2;
    state.active_player = player;
    state.priority_player = player;
    state.phase = Phase::Untap;
    state.waiting_for = WaitingFor::Priority { player };
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, player);
}

fn set_tapped(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

struct Prompt {
    player: PlayerId,
    cards: Vec<ObjectId>,
    count: usize,
    min_count: usize,
    source: ObjectId,
}

fn prompt(runner: &GameRunner) -> Prompt {
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            min_count,
            source_id,
            ..
        } => Prompt {
            player: *player,
            cards: cards.clone(),
            count: *count,
            min_count: *min_count,
            source: *source_id,
        },
        other => panic!("expected a tap/untap choice, got {other:?}"),
    }
}

fn select(runner: &mut GameRunner, cards: &[ObjectId]) {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .expect("the offered permanents are a legal selection");
}

/// Reach guard: the upkeep trigger of `source` is waiting on the stack.
fn assert_trigger_on_stack(runner: &GameRunner, source: ObjectId) {
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack.back().unwrap().source_id, source);
}

fn assert_settled(runner: &GameRunner, active: PlayerId) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == active),
        "expected priority for {active:?}, got {:?}",
        runner.state().waiting_for
    );
}

struct SixEligible {
    runner: GameRunner,
    wire: ObjectId,
    mine: Vec<ObjectId>,
    others: Vec<ObjectId>,
}

/// P1's upkeep with a four-counter Tangle Wire and six eligible P1 permanents.
fn six_eligible() -> SixEligible {
    let mut scenario = GameScenario::new_n_player(3, 7);
    let wire = add_wire(&mut scenario, 4);
    let mut mine = add_creatures(&mut scenario, P1, 3);
    mine.extend(add_lands(&mut scenario, P1, 3));
    let mut others = add_lands(&mut scenario, P0, 1);
    others.extend(add_creatures(&mut scenario, P2, 1));
    let mut runner = scenario.build();
    begin_upkeep(&mut runner, P1);
    assert_trigger_on_stack(&runner, wire);
    runner.advance_until_stack_empty();
    SixEligible {
        runner,
        wire,
        mine,
        others,
    }
}

#[test]
fn upkeep_player_chooses_one_permanent_per_fade_counter() {
    let SixEligible {
        mut runner,
        wire,
        mine,
        others,
    } = six_eligible();

    let offered = prompt(&runner);
    assert_eq!(offered.player, P1);
    assert_eq!(offered.source, wire);
    assert_eq!((offered.count, offered.min_count), (4, 4));
    assert_eq!(sorted(offered.cards), sorted(mine.clone()));

    let mut short = GameRunner::from_state(runner.state().clone());
    assert!(short
        .act(GameAction::SelectCards {
            cards: mine[..3].to_vec(),
        })
        .is_err());

    select(&mut runner, &mine[..4]);
    assert!(mine[..4].iter().all(|id| tapped(&runner, *id)));
    assert!(mine[4..].iter().all(|id| !tapped(&runner, *id)));
    assert!(others.iter().all(|id| !tapped(&runner, *id)));
    assert_settled(&runner, P1);
}

#[test]
fn ai_legal_actions_select_the_required_number() {
    let SixEligible { runner, .. } = six_eligible();
    assert_eq!(prompt(&runner).player, P1);

    let actions = legal_actions(runner.state());
    assert!(!actions.is_empty());
    assert!(
        actions
            .iter()
            .all(|action| matches!(action, GameAction::SelectCards { cards } if cards.len() == 4)),
        "{actions:?}"
    );
}

/// CR 115.10a: the choice is not targeting, so hexproof does not matter. A
/// permanent that is already tapped is not offered.
#[test]
fn hexproof_permanent_is_offered_and_tapped_one_is_not() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    let wire = add_wire(&mut scenario, 4);
    let hexproof = scenario.add_creature(P1, "Bear", 2, 2).hexproof().id();
    let lands = add_lands(&mut scenario, P1, 2);
    let mut runner = scenario.build();
    begin_upkeep(&mut runner, P1);
    assert_trigger_on_stack(&runner, wire);
    set_tapped(&mut runner, lands[1]);
    runner.advance_until_stack_empty();

    let offered = prompt(&runner);
    assert_eq!(offered.player, P1);
    assert_eq!(sorted(offered.cards), sorted(vec![hexproof, lands[0]]));

    select(&mut runner, &[hexproof, lands[0]]);
    assert!(tapped(&runner, hexproof));
    assert!(tapped(&runner, lands[0]));
    assert_settled(&runner, P1);
}

/// CR 609.3: fewer eligible permanents than counters taps all of them.
#[test]
fn short_pool_taps_everything() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    let wire = add_wire(&mut scenario, 4);
    let lands = add_lands(&mut scenario, P1, 2);
    let mut runner = scenario.build();
    begin_upkeep(&mut runner, P1);
    assert_trigger_on_stack(&runner, wire);
    runner.advance_until_stack_empty();

    let offered = prompt(&runner);
    assert_eq!(offered.player, P1);
    assert_eq!((offered.count, offered.min_count), (2, 2));
    select(&mut runner, &lands);
    assert!(lands.iter().all(|id| tapped(&runner, *id)));
    assert_settled(&runner, P1);
}

#[test]
fn empty_pool_resolves_without_a_prompt() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    let wire = add_wire(&mut scenario, 4);
    let others = add_lands(&mut scenario, P0, 1);
    let mut runner = scenario.build();
    begin_upkeep(&mut runner, P1);
    assert_trigger_on_stack(&runner, wire);
    runner.advance_until_stack_empty();

    assert_settled(&runner, P1);
    assert!(!tapped(&runner, others[0]));
}

#[test]
fn artifact_creature_is_offered_once() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    let wire = add_wire(&mut scenario, 4);
    let construct = scenario
        .add_creature(P1, "Construct", 2, 2)
        .as_artifact_creature()
        .id();
    let lands = add_lands(&mut scenario, P1, 1);
    let mut runner = scenario.build();
    begin_upkeep(&mut runner, P1);
    assert_trigger_on_stack(&runner, wire);
    runner.advance_until_stack_empty();

    let offered = prompt(&runner);
    assert_eq!(sorted(offered.cards), sorted(vec![construct, lands[0]]));
    select(&mut runner, &[construct, lands[0]]);
    assert!(tapped(&runner, construct));
    assert!(tapped(&runner, lands[0]));
    assert_settled(&runner, P1);
}

#[test]
fn zero_fade_counters_tap_nothing() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    let wire = add_wire(&mut scenario, 0);
    let lands = add_lands(&mut scenario, P1, 1);
    let mut runner = scenario.build();
    begin_upkeep(&mut runner, P1);
    assert_trigger_on_stack(&runner, wire);
    runner.advance_until_stack_empty();

    assert_settled(&runner, P1);
    assert!(!tapped(&runner, lands[0]));
}

/// CR 608.2h + CR 113.7a: a destroyed Tangle Wire's last-known counters give
/// its count, not the counters of the other Tangle Wire that stayed.
#[test]
fn destroyed_wire_uses_its_last_known_counters() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    let destroyed = add_wire(&mut scenario, 4);
    let survivor = add_wire(&mut scenario, 1);
    add_lands(&mut scenario, P1, 6);
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P1, "Shatter", true, SHATTER)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        })
        .id();
    let mut runner = scenario.build();
    begin_upkeep(&mut runner, P1);
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        runner
            .act(GameAction::OrderTriggers { order: vec![0, 1] })
            .expect("order the two Tangle Wire triggers");
    }
    assert_eq!(runner.state().stack.len(), 2);

    for _ in 0..2 {
        runner
            .state_mut()
            .add_mana_to_pool(P1, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    }
    let card_id = runner.state().objects[&shatter].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: shatter,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Shatter");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(destroyed)),
        })
        .expect("target the first Tangle Wire");
    runner.resolve_top();
    assert_eq!(runner.state().objects[&destroyed].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 2);

    let mut counts = Vec::new();
    for _ in 0..2 {
        runner.advance_until_stack_empty();
        let offered = prompt(&runner);
        assert_eq!(offered.player, P1);
        counts.push((offered.source, offered.count));
        select(&mut runner, &offered.cards[..offered.count]);
    }
    counts.sort();
    let mut expected = vec![(destroyed, 4), (survivor, 1)];
    expected.sort();
    assert_eq!(counts, expected);
    assert_settled(&runner, P1);
}

/// CR 603.3b + CR 608.2h: on its controller's upkeep the count depends on
/// whether the fading trigger has already resolved.
#[test]
fn controller_upkeep_count_follows_trigger_order() {
    let mut tap_first_seen = Vec::new();
    for order in [vec![0, 1], vec![1, 0]] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        let wire = add_wire(&mut scenario, 4);
        add_lands(&mut scenario, P0, 4);
        let mut runner = scenario.build();
        begin_upkeep(&mut runner, P0);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OrderTriggers { player: P0, .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order the two Tangle Wire triggers");

        let tap_first = matches!(
            runner
                .state()
                .stack
                .back()
                .and_then(|entry| entry.ability())
                .map(|ability| &ability.effect),
            Some(Effect::SetTapState { .. })
        );
        tap_first_seen.push(tap_first);
        let expected = if tap_first { 4 } else { 3 };

        runner.advance_until_stack_empty();
        let offered = prompt(&runner);
        assert_eq!(offered.player, P0);
        assert_eq!(offered.count, expected);
        assert!(offered.cards.contains(&wire));
        select(&mut runner, &offered.cards[..expected]);
        runner.advance_until_stack_empty();

        assert_eq!(
            runner.state().objects[&wire]
                .counters(Reader::Outside)
                .get(&CounterType::Fade),
            Some(&3)
        );
        assert_settled(&runner, P0);
    }
    assert_ne!(tap_first_seen[0], tap_first_seen[1]);
}

#[test]
fn hokori_and_rising_waters_let_the_upkeep_player_untap_one_land() {
    for is_hokori in [true, false] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        let source = if is_hokori {
            scenario
                .add_creature_from_oracle(P0, "Hokori, Dust Drinker", 2, 2, HOKORI)
                .as_legendary()
                .id()
        } else {
            scenario
                .add_enchantment_from_oracle(P0, "Rising Waters", RISING_WATERS)
                .id()
        };
        let mine = add_lands(&mut scenario, P1, 3);
        let theirs = add_lands(&mut scenario, P2, 1);
        let mut runner = scenario.build();
        for id in [mine[0], mine[1], theirs[0]] {
            set_tapped(&mut runner, id);
        }
        begin_upkeep(&mut runner, P1);
        assert_trigger_on_stack(&runner, source);
        assert!(tapped(&runner, mine[0]) && tapped(&runner, mine[1]));
        runner.advance_until_stack_empty();

        let offered = prompt(&runner);
        assert_eq!(offered.player, P1);
        assert_eq!((offered.count, offered.min_count), (1, 1));
        assert_eq!(sorted(offered.cards), sorted(vec![mine[0], mine[1]]));

        select(&mut runner, &mine[..1]);
        assert!(!tapped(&runner, mine[0]));
        assert!(tapped(&runner, mine[1]));
        assert!(tapped(&runner, theirs[0]));
        assert_settled(&runner, P1);
    }
}

/// Hokori ruling: two of them untap two lands. CR 704.5j lets two players each
/// keep one.
#[test]
fn two_hokori_untap_two_lands() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    for player in [P0, P2] {
        scenario
            .add_creature_from_oracle(player, "Hokori, Dust Drinker", 2, 2, HOKORI)
            .as_legendary();
    }
    let lands = add_lands(&mut scenario, P1, 3);
    let mut runner = scenario.build();
    for id in &lands {
        set_tapped(&mut runner, *id);
    }
    begin_upkeep(&mut runner, P1);
    assert_eq!(runner.state().stack.len(), 2);
    runner.advance_until_stack_empty();

    let first = prompt(&runner);
    assert_eq!(first.player, P1);
    assert_eq!(sorted(first.cards), sorted(lands.clone()));
    select(&mut runner, &lands[..1]);
    runner.advance_until_stack_empty();

    let second = prompt(&runner);
    assert_eq!(second.player, P1);
    assert_eq!(sorted(second.cards), sorted(lands[1..].to_vec()));
    select(&mut runner, &lands[1..2]);

    assert!(!tapped(&runner, lands[0]));
    assert!(!tapped(&runner, lands[1]));
    assert!(tapped(&runner, lands[2]));
    assert_settled(&runner, P1);
}

/// CR 601.2c: "tap target creature that player controls" stays the ability
/// controller's target.
#[test]
fn citadel_siege_controller_still_targets() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Island"; 3]);
    let siege = scenario
        .add_creature_to_hand(P0, "Citadel Siege", 0, 0)
        .as_enchantment()
        .from_oracle_text(CITADEL_SIEGE)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::White, ManaCostShard::White],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
            .collect(),
    );
    let creature = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&siege].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: siege,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Citadel Siege");
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: "Dragons".to_string(),
        })
        .expect("choose Dragons");

    for _ in 0..128 {
        match runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => break,
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority).unwrap(),
            WaitingFor::DeclareAttackers { .. } => runner.declare_attackers(&[]).unwrap(),
            ref other => panic!("unexpected prompt while advancing: {other:?}"),
        };
    }
    assert_eq!(runner.state().active_player, P1);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, selection, .. }
                if selection.current_legal_targets.contains(&TargetRef::Object(creature))
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(creature)),
        })
        .expect("target P1's creature");
    runner.advance_until_stack_empty();

    assert!(tapped(&runner, creature));
    assert_settled(&runner, P1);
}

/// CR 101.2 + CR 701.26a + CR 608.2d: a creature that can't become tapped (Ood
/// Sphere's Red-Eye) is not offered.
#[test]
fn creature_that_cant_become_tapped_is_not_offered() {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Island"; 3]);
    let plane = scenario.add_real_card(P0, "Ood Sphere", Zone::Command, db);
    let mut face = db
        .get_face_by_name("Ood Sphere")
        .expect("plane face")
        .clone();
    let types: Vec<_> = face
        .card_type
        .core_types
        .iter()
        .map(ToString::to_string)
        .collect();
    face.triggers = parse_oracle_text(
        face.oracle_text.as_deref().expect("Ood Sphere Oracle text"),
        &face.name,
        &[],
        &types,
        &face.card_type.subtypes,
    )
    .triggers;
    // The card export runs this after parsing so plane triggers function from command.
    synthesize_planechase(&mut face);
    let wire = add_wire(&mut scenario, 4);
    let wall = scenario.add_real_card(P1, "Wall of Wood", Zone::Battlefield, db);
    let lands = add_lands(&mut scenario, P1, 2);
    let mut runner = scenario.build();
    apply_card_face_to_object(runner.state_mut().objects.get_mut(&plane).unwrap(), &face);
    runner.state_mut().planar_controller = Some(P0);
    assert_eq!(active_plane(runner.state()), Some(plane));

    // CR 311.7: chaos ensues on P0's turn and P0 goads the wall with Red-Eye.
    let mut events = Vec::new();
    chaos_ensues(runner.state_mut(), &mut events);
    process_triggers(runner.state_mut(), &events);
    for _ in 0..20 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority toward Red-Eye's target prompt");
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(wall)),
        })
        .expect("goad the wall");
    runner.resolve_top();

    for _ in 0..64 {
        if runner.state().active_player == P1 && runner.state().phase == Phase::Upkeep {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority).unwrap(),
            WaitingFor::DeclareAttackers { .. } => runner.declare_attackers(&[]).unwrap(),
            ref other => panic!("unexpected prompt while advancing: {other:?}"),
        };
    }
    assert_eq!(runner.state().active_player, P1);
    assert_trigger_on_stack(&runner, wire);
    let wall_obj = &runner.state().objects[&wall];
    assert!(!wall_obj.tapped);
    assert!(active_static_definitions(runner.state(), wall_obj)
        .any(|sd| matches!(sd.mode, StaticMode::CantTap)));
    runner.advance_until_stack_empty();

    let offered = prompt(&runner);
    assert_eq!(offered.player, P1);
    assert_eq!((offered.count, offered.min_count), (2, 2));
    assert_eq!(sorted(offered.cards), sorted(lands.clone()));
    select(&mut runner, &lands);
    assert!(lands.iter().all(|id| tapped(&runner, *id)));
    assert!(!tapped(&runner, wall));
    assert_settled(&runner, P1);
}
