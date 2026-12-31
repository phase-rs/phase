//! Each-source damage whose recipient is "that creature" / "that permanent":
//! the target the preceding instruction announced (CR 608.2c). Nissa's
//! Judgment, The Bears of Littjara chapter III, and Kamahl's Will, driven
//! through casting and the Saga's own turn-based lore counter.

use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const NISSAS_JUDGMENT: &str = "Support 2. (Put a +1/+1 counter on each of up to two target creatures.)\nChoose up to one target creature an opponent controls. Each creature you control with a +1/+1 counter on it deals damage equal to its power to that creature.";
const BEARS_OF_LITTJARA: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — Create a 2/2 blue Shapeshifter creature token with changeling.\nII — Any number of target Shapeshifter creatures you control have base power and toughness 4/4.\nIII — Choose up to one target creature or planeswalker. Each creature with power 4 or greater you control deals damage equal to its power to that permanent.";
const KAMAHLS_WILL: &str = "Choose one. If you control a commander as you cast this spell, you may choose both instead.\n• Until end of turn, any number of target lands you control become 1/1 Elemental creatures with vigilance, indestructible, and haste. They're still lands.\n• Choose target creature you don't control. Each creature you control deals damage equal to its power to that creature.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";

/// Every `DamageDealt` event, as (source, recipient, amount).
fn damage_dealt(events: &[GameEvent]) -> Vec<(ObjectId, TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

/// Exactly the `expected` sources deal exactly those amounts to `recipient`,
/// and nothing else deals or is dealt damage.
fn assert_only_damage(events: &[GameEvent], recipient: ObjectId, expected: &[(ObjectId, u32)]) {
    let dealt = damage_dealt(events);
    assert_eq!(dealt.len(), expected.len(), "damage dealt: {dealt:?}");
    for &(source, amount) in expected {
        assert!(
            dealt.contains(&(source, TargetRef::Object(recipient), amount)),
            "{source:?} must deal {amount} to {recipient:?}: {dealt:?}"
        );
    }
}

fn assert_no_damage(events: &[GameEvent]) {
    let dealt = damage_dealt(events);
    assert!(dealt.is_empty(), "no damage may be dealt: {dealt:?}");
}

fn assert_settled(state: &GameState) {
    assert!(state.stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "resolution must be complete, got {:?}",
        state.waiting_for
    );
}

fn plus_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// P0 passes priority on its committed spell, and P1 answers with Unsummon on
/// `target`; then the whole stack resolves.
fn resolve_after_unsummon(
    mut committed: CastCommit<'_>,
    unsummon: ObjectId,
    target: ObjectId,
) -> Outcome {
    committed
        .act(GameAction::PassPriority)
        .expect("P0 passes so P1 can respond");
    assert!(
        matches!(
            committed.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "P1 must get priority, got {:?}",
        committed.state().waiting_for
    );
    committed.cast(unsummon).target_object(target).resolve()
}

struct NissaBoard {
    runner: GameRunner,
    judgment: ObjectId,
    unsummon: ObjectId,
    /// P0's 2/2 and 1/1, no counters.
    a: ObjectId,
    b: ObjectId,
    /// P0's 3/3 that never gets a counter.
    c: ObjectId,
    /// P0's 2/2 that starts with one +1/+1 counter.
    d: ObjectId,
    /// P1's 1/20s.
    x: ObjectId,
    y: ObjectId,
}

fn nissa_board() -> NissaBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Creature A", 2, 2).id();
    let b = scenario.add_creature(P0, "Creature B", 1, 1).id();
    let c = scenario.add_creature(P0, "Creature C", 3, 3).id();
    let d = scenario
        .add_creature(P0, "Creature D", 2, 2)
        .with_plus_counters(1)
        .id();
    let x = scenario.add_creature(P1, "Creature X", 1, 20).id();
    let y = scenario.add_creature(P1, "Creature Y", 1, 20).id();
    let judgment = scenario
        .add_spell_to_hand_from_oracle(P0, "Nissa's Judgment", false, NISSAS_JUDGMENT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::zero())
        .id();
    NissaBoard {
        runner: scenario.build(),
        judgment,
        unsummon,
        a,
        b,
        c,
        d,
        x,
        y,
    }
}

/// Casts Nissa's Judgment answering each target prompt by what its slot offers:
/// a support slot (any creature, so P0's never-chosen `d` is legal) takes the
/// next of `support` or declines; the damage slot takes `damage`. Then resolves
/// the stack and returns the resolution's events.
fn cast_judgment(
    board: &mut NissaBoard,
    support: &[ObjectId],
    damage: Option<ObjectId>,
) -> Vec<GameEvent> {
    let runner = &mut board.runner;
    let card_id = runner.state().objects[&board.judgment].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: board.judgment,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Nissa's Judgment must start");

    let mut support = support.iter().copied();
    let mut support_prompts = 0;
    let mut damage_prompts = 0;
    let mut events = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => {
                assert_eq!(player, P0);
                let slot = &target_slots[selection.current_slot];
                assert!(slot.optional, "every target is \"up to\": {slot:?}");
                let pick = if slot.legal_targets.contains(&TargetRef::Object(board.d)) {
                    support_prompts += 1;
                    support.next()
                } else {
                    assert!(
                        slot.legal_targets.contains(&TargetRef::Object(board.x)),
                        "the damage slot offers P1's creatures: {slot:?}"
                    );
                    damage_prompts += 1;
                    damage
                };
                runner
                    .act(GameAction::ChooseTarget {
                        target: pick.map(TargetRef::Object),
                    })
                    .expect("the target answer must be accepted");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let passed = runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must be accepted");
                events.extend(passed.events);
            }
            other => panic!("unexpected prompt while casting Nissa's Judgment: {other:?}"),
        }
    }
    assert!(support_prompts > 0, "support must ask for its targets");
    assert_eq!(damage_prompts, 1, "the damage target must be offered once");
    assert_settled(runner.state());
    assert_eq!(
        runner.state().objects[&board.judgment].zone,
        Zone::Graveyard,
        "the spell resolved"
    );
    events
}

/// CR 608.2c + CR 120.1: support finishes first, so A and B deal damage with
/// their new counters. D already had one; C has none and deals nothing.
#[test]
fn supported_creatures_and_prior_counter_creature_damage_the_chosen_creature() {
    let mut board = nissa_board();
    let outcome = board
        .runner
        .cast(board.judgment)
        .target_objects(&[board.a, board.b, board.x])
        .resolve();

    assert_only_damage(
        outcome.events(),
        board.x,
        &[(board.a, 3), (board.b, 2), (board.d, 3)],
    );
    assert_eq!(outcome.damage_marked(board.x), 8);
    assert_eq!(outcome.damage_marked(board.y), 0);
    for (creature, counters) in [(board.a, 1), (board.b, 1), (board.c, 0), (board.d, 1)] {
        outcome.assert_counters(creature, CounterType::Plus1Plus1, counters);
    }
    assert_settled(outcome.state());
}

/// CR 115.3: "target" appears twice, so one creature can be both a support
/// target and the damage target. X gets a counter but isn't P0's to deal damage.
#[test]
fn the_same_creature_can_be_supported_and_damaged() {
    let mut board = nissa_board();
    let outcome = board
        .runner
        .cast(board.judgment)
        .target_objects(&[board.x, board.b, board.x])
        .resolve();

    outcome.assert_counters(board.x, CounterType::Plus1Plus1, 1);
    outcome.assert_counters(board.b, CounterType::Plus1Plus1, 1);
    assert_only_damage(outcome.events(), board.x, &[(board.b, 2), (board.d, 3)]);
    assert_settled(outcome.state());
}

/// CR 115.6: with no damage target chosen, "that creature" names nothing; it
/// never falls back to a supported creature.
#[test]
fn declining_the_damage_target_deals_no_damage() {
    let mut board = nissa_board();
    let (a, b) = (board.a, board.b);
    let events = cast_judgment(&mut board, &[a, b], None);

    assert_eq!(plus_counters(board.runner.state(), a), 1);
    assert_eq!(plus_counters(board.runner.state(), b), 1);
    assert_no_damage(&events);
}

/// CR 115.6: declining support leaves the damage instruction whole.
#[test]
fn declining_support_still_damages_the_chosen_creature() {
    let mut board = nissa_board();
    let x = board.x;
    let events = cast_judgment(&mut board, &[], Some(x));

    let state = board.runner.state();
    for (creature, counters) in [
        (board.a, 0),
        (board.b, 0),
        (board.c, 0),
        (board.d, 1),
        (board.x, 0),
        (board.y, 0),
    ] {
        assert_eq!(plus_counters(state, creature), counters);
    }
    assert_only_damage(&events, board.x, &[(board.d, 3)]);
}

/// CR 608.2b: the damage target left, so no damage is dealt, but the spell
/// still resolves for its legal support targets.
#[test]
fn an_illegal_damage_target_is_dealt_no_damage() {
    let mut board = nissa_board();
    let committed = board
        .runner
        .cast(board.judgment)
        .target_objects(&[board.a, board.b, board.x])
        .commit();
    let outcome = resolve_after_unsummon(committed, board.unsummon, board.x);

    outcome.assert_zone(&[board.x], Zone::Hand);
    outcome.assert_zone(&[board.judgment, board.unsummon], Zone::Graveyard);
    outcome.assert_counters(board.a, CounterType::Plus1Plus1, 1);
    outcome.assert_counters(board.b, CounterType::Plus1Plus1, 1);
    assert_no_damage(outcome.events());
    assert_settled(outcome.state());
}

/// CR 608.2b: a support target left. It gets no counter and deals nothing; the
/// other counter-bearing creatures still damage the chosen creature.
#[test]
fn an_illegal_support_target_leaves_the_other_sources_dealing_damage() {
    let mut board = nissa_board();
    let committed = board
        .runner
        .cast(board.judgment)
        .target_objects(&[board.a, board.b, board.x])
        .commit();
    let outcome = resolve_after_unsummon(committed, board.unsummon, board.a);

    outcome.assert_zone(&[board.a], Zone::Hand);
    outcome.assert_zone(&[board.judgment, board.unsummon], Zone::Graveyard);
    assert_only_damage(outcome.events(), board.x, &[(board.b, 2), (board.d, 3)]);
    assert_settled(outcome.state());
}

struct BearsBoard {
    runner: GameRunner,
    saga: ObjectId,
    /// P0's 4/4. P0 also controls a 3/3.
    four_power: ObjectId,
    /// P1's 1/20.
    x: ObjectId,
}

/// The Bears of Littjara at two lore counters, parked in P0's upkeep so the
/// next precombat main phase adds the third (CR 715.3c).
fn bears_board() -> BearsBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let saga = scenario
        .add_creature(P0, "The Bears of Littjara", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(BEARS_OF_LITTJARA)
        .id();
    scenario.with_counter(saga, CounterType::Lore, 2);
    let four_power = scenario.add_creature(P0, "Four Power", 4, 4).id();
    scenario.add_creature(P0, "Three Power", 3, 3);
    let x = scenario.add_creature(P1, "Creature X", 1, 20).id();
    scenario.with_library_top(P0, &["Plains"; 10]);
    scenario.with_library_top(P1, &["Plains"; 10]);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    BearsBoard {
        runner,
        saga,
        four_power,
        x,
    }
}

/// Fires chapter III, answers its one "up to one" target prompt with `target`,
/// resolves it, and returns the resolution's events.
fn resolve_chapter_three(board: &mut BearsBoard, target: Option<ObjectId>) -> Vec<GameEvent> {
    let runner = &mut board.runner;
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(
        runner.state().objects[&board.saga]
            .counters(Reader::Outside)
            .get(&CounterType::Lore)
            .copied(),
        Some(3),
        "the third lore counter fires chapter III"
    );

    let mut prompts = 0;
    let mut events = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                ..
            } => {
                assert_eq!(player, P0);
                assert_eq!(target_slots.len(), 1, "\"up to one target\"");
                assert!(target_slots[0].optional);
                assert!(target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(board.x)));
                let chosen = runner
                    .act(GameAction::ChooseTarget {
                        target: target.map(TargetRef::Object),
                    })
                    .expect("the target answer must be accepted");
                events.extend(chosen.events);
                prompts += 1;
                assert!(
                    !runner.state().stack.is_empty(),
                    "chapter III waits on the stack"
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let passed = runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must be accepted");
                events.extend(passed.events);
            }
            other => panic!("unexpected prompt while resolving chapter III: {other:?}"),
        }
    }
    assert_eq!(prompts, 1, "chapter III must ask for its target");
    assert_settled(runner.state());
    events
}

/// CR 608.2c + CR 120.1: only P0's creature with power 4 or greater deals
/// damage, and only to the chosen permanent.
#[test]
fn bears_chapter_three_damages_the_chosen_permanent() {
    let mut board = bears_board();
    let x = board.x;
    let events = resolve_chapter_three(&mut board, Some(x));
    assert_only_damage(&events, x, &[(board.four_power, 4)]);
}

/// CR 115.6 + CR 120.1a: with no target chosen, "that permanent" names nothing.
/// It isn't the Saga whose lore counter triggered the chapter; damage can't be
/// dealt to that enchantment at all.
#[test]
fn bears_chapter_three_without_a_target_deals_no_damage() {
    let mut board = bears_board();
    let events = resolve_chapter_three(&mut board, None);
    assert_no_damage(&events);
}

/// Whether P0's 2/2 creature is a commander, which unlocks choosing both modes.
#[derive(Clone, Copy)]
enum CommanderSetup {
    ControlledByCaster,
    Absent,
}

struct KamahlBoard {
    runner: GameRunner,
    will: ObjectId,
    unsummon: ObjectId,
    /// P0's 2/2, the commander when there is one.
    creature: ObjectId,
    /// Three Forests P0 controls.
    lands: [ObjectId; 3],
    /// P1's 1/20.
    x: ObjectId,
    /// A Forest's printed types.
    forest_types: CardType,
}

fn kamahl_board(setup: CommanderSetup) -> KamahlBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creature = match setup {
        CommanderSetup::ControlledByCaster => scenario
            .add_creature(P0, "Test Commander", 2, 2)
            .commander()
            .id(),
        CommanderSetup::Absent => scenario.add_creature(P0, "Test Creature", 2, 2).id(),
    };
    let lands = [
        scenario.add_basic_land(P0, ManaColor::Green),
        scenario.add_basic_land(P0, ManaColor::Green),
        scenario.add_basic_land(P0, ManaColor::Green),
    ];
    let x = scenario.add_creature(P1, "Creature X", 1, 20).id();
    scenario.add_creature(P1, "Creature Y", 1, 20);
    let will = scenario
        .add_spell_to_hand_from_oracle(P0, "Kamahl's Will", true, KAMAHLS_WILL)
        .with_mana_cost(ManaCost::zero())
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::zero())
        .id();
    let runner = scenario.build();
    let forest_types = runner.state().objects[&lands[0]].card_types.clone();
    KamahlBoard {
        runner,
        will,
        unsummon,
        creature,
        lands,
        x,
        forest_types,
    }
}

const GRANTED_KEYWORDS: [Keyword; 3] =
    [Keyword::Vigilance, Keyword::Indestructible, Keyword::Haste];

/// CR 205.1b: the animated Forest is a 1/1 Elemental creature with the three
/// keywords, and keeps its own supertype, card type and subtype.
fn assert_animated(state: &GameState, land: ObjectId, forest_types: &CardType) {
    let object = &state.objects[&land];
    let types = &object.card_types;
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(1), Some(1))
    );
    assert!(types.core_types.contains(&CoreType::Creature), "{types:?}");
    assert!(types.core_types.contains(&CoreType::Land), "{types:?}");
    assert!(
        types.subtypes.iter().any(|subtype| subtype == "Elemental"),
        "{types:?}"
    );
    assert!(
        forest_types
            .subtypes
            .iter()
            .all(|subtype| types.subtypes.contains(subtype)),
        "{types:?}"
    );
    assert_eq!(types.supertypes, forest_types.supertypes);
    for keyword in &GRANTED_KEYWORDS {
        assert!(object.has_keyword(keyword), "missing {keyword:?}");
    }
}

fn assert_plain_forest(state: &GameState, land: ObjectId, forest_types: &CardType) {
    let object = &state.objects[&land];
    assert_eq!(object.card_types, *forest_types);
    for keyword in &GRANTED_KEYWORDS {
        assert!(!object.has_keyword(keyword), "unexpected {keyword:?}");
    }
}

/// CR 608.2c + CR 903.3d: with a commander both modes resolve in printed order,
/// so the lands are creatures in time to deal damage to mode 2's target. The
/// untargeted land isn't. CR 514.2: the animation ends at cleanup.
#[test]
fn kamahls_will_both_modes_animates_lands_that_then_deal_damage() {
    let mut board = kamahl_board(CommanderSetup::ControlledByCaster);
    let [first, second, third] = board.lands;
    let outcome = board
        .runner
        .cast(board.will)
        .modes(&[0, 1])
        .target_objects(&[first, second, board.x])
        .resolve();

    assert_only_damage(
        outcome.events(),
        board.x,
        &[(board.creature, 2), (first, 1), (second, 1)],
    );
    assert_eq!(outcome.damage_marked(board.x), 4);
    assert_animated(outcome.state(), first, &board.forest_types);
    assert_animated(outcome.state(), second, &board.forest_types);
    assert_plain_forest(outcome.state(), third, &board.forest_types);
    outcome.assert_zone(&[board.will], Zone::Graveyard);
    assert_settled(outcome.state());

    let state = board.runner.state_mut();
    state.phase = Phase::Cleanup;
    let _ = engine::game::turns::execute_cleanup(state, &mut Vec::new());
    engine::game::layers::flush_layers(state);
    for land in board.lands {
        assert_plain_forest(state, land, &board.forest_types);
    }
}

/// CR 700.2: the damage mode alone. P0's creature deals damage to the chosen
/// creature, and no land is animated.
#[test]
fn kamahls_will_damage_mode_alone_uses_only_creatures() {
    let mut board = kamahl_board(CommanderSetup::Absent);
    let outcome = board
        .runner
        .cast(board.will)
        .modes(&[1])
        .target_objects(&[board.x])
        .resolve();

    assert_only_damage(outcome.events(), board.x, &[(board.creature, 2)]);
    for land in board.lands {
        assert_plain_forest(outcome.state(), land, &board.forest_types);
    }
    assert_settled(outcome.state());
}

/// CR 608.2b: mode 2's target left, so no damage is dealt; in particular
/// mode 1's lands don't stand in for "that creature". Mode 1 still resolves.
#[test]
fn kamahls_will_with_an_illegal_damage_target_deals_no_damage() {
    let mut board = kamahl_board(CommanderSetup::ControlledByCaster);
    let [first, second, _] = board.lands;
    let committed = board
        .runner
        .cast(board.will)
        .modes(&[0, 1])
        .target_objects(&[first, second, board.x])
        .commit();
    let outcome = resolve_after_unsummon(committed, board.unsummon, board.x);

    outcome.assert_zone(&[board.x], Zone::Hand);
    outcome.assert_zone(&[board.will, board.unsummon], Zone::Graveyard);
    assert_animated(outcome.state(), first, &board.forest_types);
    assert_animated(outcome.state(), second, &board.forest_types);
    assert_no_damage(outcome.events());
    assert_settled(outcome.state());
}
