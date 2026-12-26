//! CR 109.2 + CR 603.10a: a zone-change trigger whose subject names a permanent
//! (a typed permanent, a subtype, or an enchanted/attached object) defaults to
//! a battlefield origin. These witnesses drive public game actions through the
//! printed fixture rows and the live parser.

use std::collections::BTreeSet;

use engine::database::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const GENJU_ORACLE: &str = "Enchant Forest\n{2}: Enchanted Forest becomes a 4/4 green Spirit creature until end of turn. It's still a land.\nWhen enchanted Forest is put into a graveyard, you may return this card from your graveyard to your hand.";
const GREMLIN_ORACLE: &str = "Enchant artifact\nAt the beginning of your end step, this Aura deals 2 damage to enchanted artifact's controller.\nWhen enchanted artifact is put into a graveyard, create a 2/2 red Gremlin creature token.";

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, colors: &[ManaType]) {
    for color in colors {
        runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(*color, ObjectId(0), false, vec![]));
    }
}

fn life_of(state: &GameState, player: PlayerId) -> i32 {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .life
}

struct SettleOutcome {
    optional_prompts: usize,
}

/// Pass priority and resolve the stack. Accepts every optional ("you may")
/// prompt and records how many were offered.
fn settle(runner: &mut GameRunner) -> SettleOutcome {
    let mut outcome = SettleOutcome {
        optional_prompts: 0,
    };
    for _ in 0..200 {
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                outcome.optional_prompts += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accepting the optional effect is accepted");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return outcome,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is accepted");
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("stack did not settle");
}

fn advance_to_precombat_main_of(runner: &mut GameRunner, player: PlayerId, after_turn: u32) {
    for _ in 0..600 {
        let state = runner.state();
        if state.turn_number > after_turn
            && state.active_player == player
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        let waiting = state.waiting_for.clone();
        match waiting {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority while advancing turns is accepted");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declaring no attackers is accepted");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declaring no blockers is accepted");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::DiscardChoice { .. } => {
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("no-op cleanup discard is accepted");
            }
            other => panic!("unexpected prompt while advancing turns: {other:?}"),
        }
    }
    panic!(
        "never reached {player:?}'s precombat main; turn {} phase {:?} waiting {:?}",
        runner.state().turn_number,
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn gremlin_tokens(state: &GameState) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = state
        .objects
        .values()
        .filter(|obj| {
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Gremlin")
        })
        .map(|obj| obj.id)
        .collect();
    ids.sort_by_key(|id| id.0);
    ids
}

/// Syr Vondam + animated Mutavault + Unmake: "Whenever another creature you
/// control dies or is put into exile" must fire when the exiled creature was
/// only a land on the battlefield before Unmake animated nothing — Mutavault
/// was animated by its own ability. One trigger: +1/+1 counter on Syr Vondam
/// and 1 life.
#[test]
fn syr_vondam_triggers_when_another_creature_is_put_into_exile() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let vondam = s.add_real_card(P0, "Syr Vondam, Sunstar Exemplar", Zone::Battlefield, db);
    let vault = s.add_real_card(P0, "Mutavault", Zone::Battlefield, db);
    let unmake = s.add_real_card(P1, "Unmake", Zone::Hand, db);
    s.with_mana_pool(P0, pool(&[ManaType::Colorless]));
    s.with_mana_pool(P1, pool(&[ManaType::Black; 3]));
    let mut runner = s.build();
    let life_before = life_of(runner.state(), P0);

    runner.activate(vault, 1).resolve();
    assert!(
        runner.state().objects[&vault]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach guard: Mutavault's animation is active"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority to cast Unmake; got {:?}",
        runner.state().waiting_for
    );
    runner.cast(unmake).target_object(vault).resolve();
    settle(&mut runner);

    assert_eq!(
        runner.state().objects[&vault].zone,
        Zone::Exile,
        "reach guard: Unmake exiled Mutavault"
    );
    let counters = runner.state().objects[&vondam].counters(Reader::Outside);
    assert_eq!(
        counters.get(&CounterType::Plus1Plus1),
        Some(&1),
        "Syr Vondam must get exactly one +1/+1 counter"
    );
    assert_eq!(
        life_of(runner.state(), P0),
        life_before + 1,
        "Syr Vondam's controller must gain exactly 1 life"
    );
}

/// Kaya's Ghostform on Grizzly Bears + Unmake: the Aura's exile half must fire
/// when the enchanted creature is put into exile from the battlefield.
#[test]
fn kayas_ghostform_triggers_when_enchanted_creature_is_put_into_exile() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let ghostform = s.add_real_card(P0, "Kaya's Ghostform", Zone::Hand, db);
    let unmake = s.add_real_card(P1, "Unmake", Zone::Hand, db);
    s.with_mana_pool(P0, pool(&[ManaType::Black]));
    s.with_mana_pool(P1, pool(&[ManaType::Black; 3]));
    let mut runner = s.build();

    runner.cast(ghostform).target_object(bears).resolve();
    assert_eq!(
        runner.state().objects[&ghostform].attached_to,
        Some(bears.into()),
        "reach guard: Kaya's Ghostform is attached to Grizzly Bears"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority to cast Unmake; got {:?}",
        runner.state().waiting_for
    );
    // Resolve only Unmake. Stop once its trigger is on the stack, before the
    // trigger resolves, so the count is of triggers this move produced.
    let mut cast = runner.cast(unmake).target_object(bears).commit();
    let mut reached_trigger_window = false;
    for _ in 0..64 {
        let state = cast.state();
        let ghostform_triggers = state
            .stack
            .iter()
            .filter(|entry| {
                entry.source_id == ghostform
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
            })
            .count();
        if ghostform_triggers > 0 && matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            reached_trigger_window = true;
            break;
        }
        match state.waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(cast.state_mut());
            }
            WaitingFor::Priority { .. } => {
                cast.act(GameAction::PassPriority)
                    .expect("passing priority while Unmake resolves is accepted");
            }
            other => panic!("unexpected prompt while resolving Unmake: {other:?}"),
        }
    }
    assert!(
        reached_trigger_window,
        "reach guard: Kaya's Ghostform's trigger must reach the stack"
    );
    let ghostform_triggers = cast
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == ghostform
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count();
    assert_eq!(
        ghostform_triggers, 1,
        "Kaya's Ghostform must have exactly one triggered ability on the stack"
    );
    assert_eq!(
        cast.state().objects[&bears].zone,
        Zone::Exile,
        "reach guard: Unmake exiled Grizzly Bears"
    );
    assert_eq!(
        cast.state().objects[&ghostform].zone,
        Zone::Graveyard,
        "Kaya's Ghostform leaves the battlefield when its host is exiled"
    );

    // Keep driving through the Ghostform trigger's resolution: it returns the
    // exiled card to the battlefield under its controller's control.
    let mut drained = false;
    for _ in 0..64 {
        match cast.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(cast.state_mut());
            }
            WaitingFor::Priority { .. } if cast.state().stack.is_empty() => {
                drained = true;
                break;
            }
            WaitingFor::Priority { .. } => {
                cast.act(GameAction::PassPriority)
                    .expect("passing priority while the Ghostform trigger resolves is accepted");
            }
            other => panic!("unexpected prompt while resolving the Ghostform trigger: {other:?}"),
        }
    }
    assert!(drained, "the stack must empty after Ghostform's trigger");
    assert_eq!(
        cast.state().objects[&bears].zone,
        Zone::Battlefield,
        "Kaya's Ghostform's trigger must return Grizzly Bears to the battlefield"
    );
    assert_eq!(
        cast.state().objects[&bears].controller,
        P0,
        "Grizzly Bears returns under Kaya's Ghostform's controller (P0)"
    );
    assert_eq!(
        cast.state().objects[&ghostform].zone,
        Zone::Graveyard,
        "Kaya's Ghostform stays in the graveyard after the return"
    );
}

/// Genju of the Cedars (absent from the fixture, so built from its verbatim
/// Oracle text) on a Forest + Stone Rain from the opponent: its optional
/// return-to-hand trigger must fire and accept.
#[test]
fn genju_of_the_cedars_triggers_when_enchanted_forest_is_put_into_graveyard() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..10 {
        s.add_card_to_library_top(P0, "Library Filler");
        s.add_card_to_library_top(P1, "Library Filler");
    }
    let forest = s.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let genju = s
        .add_spell_to_hand(P0, "Genju of the Cedars", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .from_oracle_text_with_keywords(&["enchant"], GENJU_ORACLE)
        .id();
    let rain = s.add_real_card(P1, "Stone Rain", Zone::Hand, db);
    s.with_mana_pool(P0, pool(&[ManaType::Green]));
    let mut runner = s.build();
    let start_turn = runner.state().turn_number;

    runner.cast(genju).target_object(forest).resolve();
    assert_eq!(
        runner.state().objects[&genju].attached_to,
        Some(forest.into()),
        "reach guard: Genju of the Cedars is attached to the Forest"
    );

    advance_to_precombat_main_of(&mut runner, P1, start_turn);
    add_mana(&mut runner, P1, &[ManaType::Red; 3]);
    runner
        .cast(rain)
        .target_object(forest)
        .commit()
        .stop_at_optional()
        .resolve();
    let outcome = settle(&mut runner);

    assert_eq!(
        runner.state().objects[&forest].zone,
        Zone::Graveyard,
        "reach guard: Stone Rain destroyed the Forest"
    );
    assert_eq!(
        outcome.optional_prompts, 1,
        "Genju's optional return-to-hand trigger must be offered"
    );
    assert_eq!(
        runner.state().objects[&genju].zone,
        Zone::Hand,
        "Genju of the Cedars returns from the graveyard to its owner's hand"
    );
}

/// Gremlin Infestation on an artifact + Lightning Bolt destroying it: the
/// enchanted-artifact graveyard trigger must create exactly one 2/2 red
/// Gremlin token.
#[test]
fn gremlin_infestation_triggers_when_enchanted_artifact_is_put_into_graveyard() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let thopter = s.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    // Gremlin Infestation is built from its verbatim Oracle text so the witness
    // exercises the live parser, not only the fixture row's parse.
    let infestation = s
        .add_spell_to_hand(P0, "Gremlin Infestation", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
        .from_oracle_text_with_keywords(&["enchant"], GREMLIN_ORACLE)
        .id();
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Red,
            ManaType::Red,
        ]),
    );
    let mut runner = s.build();

    runner.cast(infestation).target_object(thopter).resolve();
    assert_eq!(
        runner.state().objects[&infestation].attached_to,
        Some(thopter.into()),
        "reach guard: Gremlin Infestation is attached to Ornithopter"
    );
    runner.cast(bolt).target_object(thopter).resolve();
    settle(&mut runner);

    assert_eq!(
        runner.state().objects[&thopter].zone,
        Zone::Graveyard,
        "reach guard: Lightning Bolt destroyed the enchanted artifact"
    );
    let tokens = gremlin_tokens(runner.state());
    assert_eq!(
        tokens.len(),
        1,
        "expected exactly one Gremlin token, found {:?}",
        tokens
            .iter()
            .map(|id| {
                let obj = &runner.state().objects[id];
                (&obj.name, obj.controller, obj.zone)
            })
            .collect::<Vec<_>>()
    );
    let token = &runner.state().objects[&tokens[0]];
    assert_eq!(token.controller, P0);
    assert!(token.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(token.power(Reader::Outside), Some(2));
    assert_eq!(token.toughness(Reader::Outside), Some(2));
    let colors: BTreeSet<ManaColor> = token.color.iter().copied().collect();
    assert_eq!(colors, BTreeSet::from([ManaColor::Red]));
}

/// Count triggered abilities on the stack whose source is `source`.
fn triggered_abilities_on_stack(state: &GameState, source: ObjectId) -> usize {
    state
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

/// Drive a committed cast until `source` has a triggered ability on the stack
/// at a priority window, or until the stack empties. Returns the number of
/// triggered abilities from `source` on the stack at that point.
fn drive_cast_observing_source_triggers(mut cast: CastCommit<'_>, source: ObjectId) -> usize {
    for _ in 0..128 {
        let triggers = triggered_abilities_on_stack(cast.state(), source);
        if triggers > 0 && matches!(cast.state().waiting_for, WaitingFor::Priority { .. }) {
            return triggers;
        }
        match cast.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(cast.state_mut());
            }
            WaitingFor::Priority { .. } if cast.state().stack.is_empty() => return 0,
            WaitingFor::Priority { .. } => {
                cast.act(GameAction::PassPriority)
                    .expect("passing priority while the cast resolves is accepted");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                cast.act(GameAction::SelectCards { cards })
                    .expect("selecting the offered cards is accepted");
            }
            other => panic!("unexpected prompt while observing triggers: {other:?}"),
        }
    }
    panic!("cast did not reach a trigger window or empty stack");
}

/// Kaya, Spirits' Justice (k.jsonl:87; F1/F5): her mixed "creatures you control
/// and/or creature cards in your graveyard" subject triggers once for a
/// creature on the battlefield that is put into exile, and not for a creature
/// card exiled from her controller's hand.
#[test]
fn kaya_spirits_justice_triggers_for_battlefield_creature_only() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let kaya = s.add_real_card(P0, "Kaya, Spirits' Justice", Zone::Battlefield, db);
    let vault = s.add_real_card(P0, "Mutavault", Zone::Battlefield, db);
    let unmake = s.add_real_card(P1, "Unmake", Zone::Hand, db);
    s.with_mana_pool(P0, pool(&[ManaType::Colorless]));
    s.with_mana_pool(P1, pool(&[ManaType::Black; 3]));
    let mut runner = s.build();

    runner.activate(vault, 1).resolve();
    assert!(
        runner.state().objects[&vault]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach guard: Mutavault's animation is active"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority to cast Unmake; got {:?}",
        runner.state().waiting_for
    );
    let cast = runner.cast(unmake).target_object(vault).commit();
    let triggers = drive_cast_observing_source_triggers(cast, kaya);
    assert_eq!(
        runner.state().objects[&vault].zone,
        Zone::Exile,
        "reach guard: Unmake exiled the animated Mutavault"
    );
    assert_eq!(
        triggers, 1,
        "Kaya must trigger exactly once for an animated Mutavault exiled from the battlefield"
    );
}

/// Positive graveyard leg of Kaya's mixed subject: a creature card exiled from
/// her controller's graveyard triggers her once.
#[test]
fn kaya_spirits_justice_triggers_for_creature_card_from_graveyard() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let kaya = s.add_real_card(P0, "Kaya, Spirits' Justice", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let purge = s.add_real_card(P1, "Coffin Purge", Zone::Hand, db);
    s.with_mana_pool(P1, pool(&[ManaType::Black]));
    let mut runner = s.build();

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority to cast Coffin Purge; got {:?}",
        runner.state().waiting_for
    );
    let cast = runner.cast(purge).target_object(bears).commit();
    let triggers = drive_cast_observing_source_triggers(cast, kaya);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Exile,
        "reach guard: Coffin Purge exiled the creature card from the graveyard"
    );
    assert_eq!(
        triggers, 1,
        "Kaya must trigger exactly once for a creature card exiled from her controller's graveyard"
    );
}

/// Negative hand leg: a creature card exiled from Kaya's controller's hand is
/// neither a creature they control nor a creature card in their graveyard, so
/// she must not trigger.
#[test]
fn kaya_spirits_justice_does_not_trigger_for_creature_card_from_hand() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let kaya = s.add_real_card(P1, "Kaya, Spirits' Justice", Zone::Battlefield, db);
    let bears = s.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
    let giant = s.add_real_card(P1, "Hill Giant", Zone::Hand, db);
    let witness = s.add_real_card(P0, "Witness the End", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Black,
        ]),
    );
    let mut runner = s.build();

    let cast = runner.cast(witness).target_player(P1).commit();
    let triggers = drive_cast_observing_source_triggers(cast, kaya);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Exile,
        "reach guard: Witness the End exiled Grizzly Bears from P1's hand"
    );
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Exile,
        "reach guard: Witness the End exiled Hill Giant from P1's hand"
    );
    assert_eq!(
        triggers, 0,
        "Kaya must not trigger for a creature card exiled from her controller's hand"
    );
}
