//! CR 109.2 + CR 603.10a: a zone-change trigger whose subject names a permanent
//! (a typed permanent, a subtype, or an enchanted/attached object) defaults to
//! a battlefield origin. These witnesses drive public game actions through the
//! printed fixture rows and the live parser.

use std::collections::BTreeSet;

use engine::database::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const GENJU_ORACLE: &str = "Enchant Forest\n{2}: Enchanted Forest becomes a 4/4 green Spirit creature until end of turn. It's still a land.\nWhen enchanted Forest is put into a graveyard, you may return this card from your graveyard to your hand.";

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
    runner.cast(unmake).target_object(bears).resolve();
    settle(&mut runner);

    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "Kaya's Ghostform must return the exiled Grizzly Bears to the battlefield"
    );
    assert_eq!(
        runner.state().objects[&bears].controller,
        P0,
        "Grizzly Bears returns under P0's control"
    );
    assert_eq!(
        runner.state().objects[&ghostform].zone,
        Zone::Graveyard,
        "Kaya's Ghostform leaves the battlefield when its host is exiled"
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
    let infestation = s.add_real_card(P0, "Gremlin Infestation", Zone::Hand, db);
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
