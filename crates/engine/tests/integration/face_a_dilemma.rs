//! "Whenever you face a dilemma" (TRK). CR 700.17: a player faces a dilemma
//! whenever they choose one or more modes for a spell or ability. The mode
//! choices it reads are CR 700.2a (spells and activated abilities, CR 601.2b /
//! CR 602.2b), CR 700.2b (triggered abilities, CR 603.3c) and CR 700.2e (a
//! player other than the controller chooses).
//!
//! One dilemma is faced per mode-choice announcement, not per mode. The trigger
//! event happens as the modes are announced (CR 603.2); the per-turn history is
//! written once the announcement reaches the stack (CR 601.2i + CR 734.1: an
//! undone announcement records nothing). A stack copy inherits the chosen
//! modes and faces no dilemma (CR 707.10 + CR 700.2g), but a copy of a card
//! that is cast announces its own modes and faces one (CR 707.12). Ruling
//! 2025-06-06 (Umaro, Raging Yeti; Summon: Magus Sisters): "you choose a mode
//! at random", so a nonempty random draw faces one dilemma.
//!
//! Every named card below is the printed card, added from the curated card
//! database through `add_real_card`; its printed cost is paid with basic lands.
//! Textless fillers (vanilla creatures, library cards, basic lands) remain
//! scenario builders. The opponent-chooses rows use the printed Library of
//! Lat-Nam ({4}{U}); only the dilemma flow and the first mode's delayed draw
//! are asserted. It is added from the curated card database; no synthetic card
//! remains here.

use engine::database::card_db::CardDatabase;
use engine::game::ability_utils::flatten_targets_in_chain;
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{DelayedTriggerCondition, Effect, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::PlayerActionKind;
use engine::types::game_state::{ActionResult, CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::log::{GameLogEntry, LogSegment};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// `player`'s faced dilemmas in the per-turn history.
fn dilemmas(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .player_actions_this_turn
        .iter()
        .filter(|(actor, kind)| *actor == player && *kind == PlayerActionKind::FaceDilemma)
        .count()
}

fn hand_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// CR 603.7: exactly one delayed trigger, controlled by `controller`, waits for
/// the beginning of the next upkeep.
fn assert_one_upkeep_delayed_trigger(runner: &GameRunner, controller: PlayerId) {
    let triggers = &runner.state().delayed_triggers;
    assert_eq!(triggers.len(), 1, "exactly one delayed trigger registered");
    assert_eq!(
        triggers[0].controller, controller,
        "the card's controller owns the delayed trigger"
    );
    assert_eq!(
        triggers[0].condition,
        DelayedTriggerCondition::AtNextPhase {
            phase: Phase::Upkeep
        },
        "the trigger fires at the beginning of the next upkeep"
    );
}

/// P0's precombat main phase, five library cards per seat.
fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    scenario
}

fn add_seven(scenario: &mut GameScenario, player: PlayerId, db: &CardDatabase) -> ObjectId {
    scenario.add_real_card(player, "Seven of Nine", Zone::Battlefield, db)
}

/// Abzan Charm in P0's hand, with its printed {W}{B}{G} payable.
fn add_abzan_charm(scenario: &mut GameScenario, db: &CardDatabase) -> ObjectId {
    for color in [ManaColor::White, ManaColor::Black, ManaColor::Green] {
        scenario.add_basic_land(P0, color);
    }
    scenario.add_real_card(P0, "Abzan Charm", Zone::Hand, db)
}

/// Prompts answered by `drive`, consumed in order; anything unplanned panics.
#[derive(Default)]
struct Plan {
    modes: Vec<Vec<usize>>,
    targets: Vec<TargetRef>,
    optional: Vec<bool>,
    /// Answer a target prompt after the planned targets ran out by declining to
    /// choose another ("up to X target creatures", CR 601.2c).
    stop_choosing_targets: bool,
}

/// The actor of each mode and optional prompt `drive` answered.
#[derive(Debug, Default)]
struct Record {
    mode_choosers: Vec<PlayerId>,
    optional_actors: Vec<PlayerId>,
    /// `(player, choices)` of each `PayCost` prompt, answered with every choice.
    cost_choices: Vec<(PlayerId, Vec<ObjectId>)>,
}

/// The game-log entries published by the actions a row drives, read from each
/// `ActionResult` the production boundary returns.
#[derive(Default)]
struct Narration {
    entries: Vec<GameLogEntry>,
}

impl Narration {
    /// Submit `action` through the runner and keep the entries it published.
    fn act(
        &mut self,
        runner: &mut GameRunner,
        action: GameAction,
    ) -> Result<ActionResult, EngineError> {
        let result = runner.act(action)?;
        self.entries.extend(result.log_entries.iter().cloned());
        Ok(result)
    }

    /// `cast`, collecting its entries.
    fn cast(&mut self, runner: &mut GameRunner, spell: ObjectId) {
        let card_id = runner.state().objects[&spell].card_id;
        self.act(
            runner,
            GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("cast the spell");
    }

    /// Lines "<player> faces a dilemma" narrated so far.
    fn faces_a_dilemma(&self, player: PlayerId) -> usize {
        self.entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry.segments.as_slice(),
                    [
                        LogSegment::PlayerName { player_id, .. },
                        LogSegment::Text(space),
                        LogSegment::Text(label),
                    ] if *player_id == player && space == " " && label == "faces a dilemma"
                )
            })
            .count()
    }
}

/// Answer every prompt from `plan` until the stack is empty at priority.
fn drive(runner: &mut GameRunner, plan: Plan) -> Record {
    drive_logged(runner, plan, &mut Narration::default())
}

/// `drive`, collecting the game-log entries of every action it submits.
fn drive_logged(runner: &mut GameRunner, plan: Plan, log: &mut Narration) -> Record {
    let Plan {
        modes,
        targets,
        optional,
        stop_choosing_targets,
    } = plan;
    let mut modes = modes.into_iter();
    let mut targets = targets.into_iter();
    let mut optional = optional.into_iter();
    let mut record = Record::default();
    for _ in 0..256 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ModeChoice { player, .. }
            | WaitingFor::AbilityModeChoice { player, .. } => {
                record.mode_choosers.push(player);
                let indices = modes.next().expect("unplanned mode prompt");
                log.act(runner, GameAction::SelectModes { indices })
                    .expect("choose the planned modes");
            }
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                let target = match targets.next() {
                    Some(target) => Some(target),
                    None if stop_choosing_targets => None,
                    None => panic!("unplanned target prompt"),
                };
                log.act(runner, GameAction::ChooseTarget { target })
                    .expect("choose the planned target");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                record.optional_actors.push(player);
                let accept = optional.next().expect("unplanned optional prompt");
                log.act(runner, GameAction::DecideOptionalEffect { accept })
                    .expect("answer the optional prompt");
            }
            WaitingFor::ScryChoice { cards, .. } | WaitingFor::SurveilChoice { cards, .. } => {
                log.act(runner, GameAction::SelectCards { cards })
                    .expect("keep the cards on top");
            }
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                log.act(runner, GameAction::SelectCards { cards })
                    .expect("cast every offered copy");
            }
            WaitingFor::PayCost {
                player, choices, ..
            } => {
                record.cost_choices.push((player, choices.clone()));
                log.act(runner, GameAction::SelectCards { cards: choices })
                    .expect("pay the cost with its only choice");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return record;
                }
                log.act(runner, GameAction::PassPriority)
                    .expect("pass priority while the stack resolves");
            }
            other => panic!("unexpected prompt {other:?}; record {record:?}"),
        }
    }
    panic!("the stack did not resolve: {record:?}");
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
}

/// R1 — CR 601.2b + CR 700.2a: casting a modal spell faces one dilemma; Seven
/// of Nine draws once and the history records one dilemma.
#[test]
fn spell_mode_choice_faces_a_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let life = runner.life(P0);
    cast(&mut runner, charm);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(record.mode_choosers, vec![P0]);
    // The charm left; it drew two; Seven drew one.
    assert_eq!(hand_len(&runner, P0), hand - 1 + 2 + 1);
    assert_eq!(runner.life(P0), life - 2, "REACH: the charm resolved");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R2 — CR 700.2a + CR 700.2d: two modes chosen are one dilemma.
#[test]
fn two_modes_are_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let melkotian = scenario.add_real_card(P0, "Melkotian Adjudicator", Zone::Battlefield, db);
    // Atarka's Command {R}{G}.
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Green);
    let command = scenario.add_real_card(P0, "Atarka's Command", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let p1_life = runner.life(P1);
    cast(&mut runner, command);
    drive(
        &mut runner,
        Plan {
            modes: vec![vec![1, 3]],
            ..Plan::default()
        },
    );
    assert_eq!(runner.life(P1), p1_life - 3, "REACH: the command resolved");
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1 + 1,
        "Seven drew exactly one"
    );
    assert_eq!(plus_counters(&runner, melkotian), 1);
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R4a — CR 602.2b + CR 700.2a: an activated ability's mode choice faces a
/// dilemma; the history is written when the ability reaches the stack.
#[test]
fn activated_mode_choice_faces_a_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let cankerbloom = scenario.add_real_card(P0, "Cankerbloom", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: cankerbloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Cankerbloom");
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![2]],
            ..Plan::default()
        },
    );
    assert_eq!(record.mode_choosers, vec![P0]);
    assert_eq!(
        runner.state().objects[&cankerbloom].zone,
        Zone::Graveyard,
        "REACH: the sacrifice cost was paid"
    );
    assert_eq!(hand_len(&runner, P0), hand + 1, "Seven drew one");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R4c — CR 603.2 + CR 602.2b: the dilemma is faced at the mode choice, before
/// the cost sacrifices Seven of Nine (P0's only artifact, so the sacrifice
/// prompt offers only Seven), and Seven's trigger still fires: Seven was on
/// the battlefield when the event happened.
#[test]
fn trigger_source_sacrificed_as_the_cost_still_triggers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let seven = add_seven(&mut scenario, P0, db);
    let lobelia = scenario.add_real_card(P0, "Lobelia, Defender of Bag End", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let lives = (runner.life(P0), runner.life(P1));
    runner
        .act(GameAction::ActivateAbility {
            source_id: lobelia,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Lobelia");
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(record.cost_choices, vec![(P0, vec![seven])]);
    assert_eq!(runner.state().objects[&seven].zone, Zone::Graveyard);
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (lives.0 + 2, lives.1 - 2),
        "REACH: the mode resolved"
    );
    assert_eq!(hand_len(&runner, P0), hand + 1, "Seven's draw resolved");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R5 — CR 603.3c + CR 700.2b: a modal triggered ability's mode choice faces a
/// dilemma.
#[test]
fn triggered_mode_choice_faces_a_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    // Charming Prince {1}{W}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let life = runner.life(P0);
    cast(&mut runner, prince);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(record.mode_choosers, vec![P0]);
    assert_eq!(runner.life(P0), life + 3, "REACH: the mode resolved");
    assert_eq!(hand_len(&runner, P0), hand - 1 + 1, "Seven drew one");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R7 + R15 — "whenever YOU face a dilemma": P0's choice fires P0's Elim
/// Garak and Obsidian Order Operative, never P1's copies.
#[test]
fn only_the_choosers_dilemma_abilities_trigger() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    scenario.add_real_card(P0, "Elim Garak, Simple Tailor", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Obsidian Order Operative", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Elim Garak, Simple Tailor", Zone::Battlefield, db);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let (p0, p1) = (runner.life(P0), runner.life(P1));
    cast(&mut runner, charm);
    drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    // Charm: P0 −2. Garak: P1 −2, P0 +2. Operative: P1 −1, P0 +1. P1's Garak
    // does not fire, so P0 loses nothing more.
    assert_eq!(runner.life(P0), p0 - 2 + 2 + 1);
    assert_eq!(runner.life(P1), p1 - 2 - 1);
    assert_eq!(dilemmas(&runner, P0), 1);
    assert_eq!(dilemmas(&runner, P1), 0);
}

/// R8 — CR 700.2e: "An opponent chooses one" — the opponent who chooses faces
/// the dilemma, not the caster.
#[test]
fn the_mode_chooser_faces_the_dilemma_not_the_caster() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    scenario.add_real_card(P1, "Obsidian Order Operative", Zone::Battlefield, db);
    // Library of Lat-Nam {4}{U}: four generic plus one blue pip.
    for color in [
        ManaColor::Blue,
        ManaColor::White,
        ManaColor::Black,
        ManaColor::Red,
        ManaColor::Green,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let library = scenario.add_real_card(P0, "Library of Lat-Nam", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let (p0, p1) = (runner.life(P0), runner.life(P1));
    cast(&mut runner, library);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![0]],
            ..Plan::default()
        },
    );
    assert_eq!(record.mode_choosers, vec![P1]);
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1,
        "the cast left the hand; the delayed draw waits for the upkeep"
    );
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (p0 - 1, p1 + 1),
        "the chooser's Operative drains P0; the card itself changes no life"
    );
    assert_one_upkeep_delayed_trigger(&runner, P0);
    assert_eq!(dilemmas(&runner, P0), 0);
    assert_eq!(dilemmas(&runner, P1), 1);
}

/// R9 — CR 707.10 + CR 700.2g: a stack copy inherits the modes and faces no dilemma.
#[test]
fn a_copy_faces_no_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    // Atarka's Command {R}{G}, Twincast {U}{U}.
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Green);
    let command = scenario.add_real_card(P0, "Atarka's Command", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let p1 = runner.life(P1);
    cast(&mut runner, command);
    runner
        .act(GameAction::SelectModes {
            indices: vec![1, 3],
        })
        .expect("choose the command's modes");
    cast(&mut runner, twincast);
    drive(
        &mut runner,
        Plan {
            targets: vec![TargetRef::Object(command)],
            optional: vec![false],
            ..Plan::default()
        },
    );
    assert_eq!(runner.life(P1), p1 - 6, "REACH: the copy resolved");
    assert_eq!(hand_len(&runner, P0), hand - 2 + 1, "Seven drew once");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// Seed `player`'s mana pool, once per test, with each `(kind, amount)`.
fn float_mana(scenario: &mut GameScenario, player: PlayerId, mana: &[(ManaType, usize)]) {
    let units = mana
        .iter()
        .flat_map(|&(kind, amount)| vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); amount])
        .collect();
    scenario.with_mana_pool(player, units);
}

/// Activate `source`'s first ability, paying from the pool.
#[track_caller]
fn activate(runner: &mut GameRunner, source: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the ability");
}

/// R9b — CR 707.12 + CR 601.2b + CR 700.17: casting a copy of a modal card
/// announces its modes, so it faces one dilemma. Mizzix's Mastery ("Exile
/// target card that's an instant or sorcery from your graveyard. For each card
/// exiled this way, copy it, and you may cast the copy without paying its mana
/// cost.") casts a copy of Abzan Charm, and all seven "whenever you face a
/// dilemma" cards see it once. The Mastery itself has no modes.
#[test]
fn a_cast_copy_of_a_modal_card_triggers_every_dilemma_observer_once() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let jett = scenario.add_real_card(P0, "Jett Reno, Problem Solver", Zone::Battlefield, db);
    let melkotian = scenario.add_real_card(P0, "Melkotian Adjudicator", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Elim Garak, Simple Tailor", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Obsidian Order Operative", Zone::Battlefield, db);
    let tell_me = scenario.add_real_card(P0, "Tell Me What You See", Zone::Battlefield, db);
    let lorca = scenario.add_real_card(P0, "Gabriel Lorca, Mirror Menace", Zone::Graveyard, db);
    let charm = scenario.add_real_card(P0, "Abzan Charm", Zone::Graveyard, db);
    let mastery = scenario.add_real_card(P0, "Mizzix's Mastery", Zone::Hand, db);
    // The Mastery's {3}{R}; the Swamp is left for Lorca's {B}.
    float_mana(&mut scenario, P0, &[(ManaType::Red, 4)]);
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let (p0, p1) = (runner.life(P0), runner.life(P1));
    cast(&mut runner, mastery);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            targets: vec![TargetRef::Object(charm)],
            // Lorca's payment and Tell Me What You See's return, in either order.
            optional: vec![true, true],
            ..Plan::default()
        },
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0],
        "the copy's caster chose its mode"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
    assert_eq!(runner.state().objects[&charm].zone, Zone::Exile);
    assert_eq!(plus_counters(&runner, jett), 1);
    assert_eq!(plus_counters(&runner, melkotian), 1);
    assert_eq!(runner.life(P1), p1 - 2 - 1, "Garak and the Operative");
    assert_eq!(
        runner.life(P0),
        p0 + 2 + 1 - 2,
        "Garak and the Operative gain 3; the copied charm's draw mode costs 2"
    );
    assert_eq!(runner.state().objects[&lorca].zone, Zone::Hand);
    assert!(runner.state().objects[&swamp].tapped, "Lorca's {{B}}");
    assert_eq!(runner.state().objects[&tell_me].zone, Zone::Hand);
    // The Mastery left; the copy drew two, Seven drew one, and Lorca and
    // Tell Me What You See came back.
    assert_eq!(hand_len(&runner, P0), hand - 1 + 2 + 1 + 2);
}

/// R9c — CR 707.12 + CR 700.17: each activation of Isochron Scepter ("You may
/// copy the exiled card. If you do, you may cast the copy without paying its
/// mana cost.") casts a new copy of the imprinted Boros Charm, so each faces its
/// own mode prompt and dilemma. Declining the cast faces none. Voltaic Key
/// ("{1}, {T}: Untap target artifact.") untaps the Scepter in between.
#[test]
fn each_isochron_scepter_copy_faces_its_own_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let seven = add_seven(&mut scenario, P0, db);
    let keys = [(); 2].map(|()| scenario.add_real_card(P0, "Voltaic Key", Zone::Battlefield, db));
    let scepter = scenario.add_real_card(P0, "Isochron Scepter", Zone::Hand, db);
    scenario.add_real_card(P0, "Boros Charm", Zone::Hand, db);
    // The Scepter's {2}, three activations of it, and one of each Key.
    float_mana(&mut scenario, P0, &[(ManaType::Colorless, 10)]);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let p1 = runner.life(P1);
    cast(&mut runner, scepter);
    drive(
        &mut runner,
        Plan {
            optional: vec![true],
            ..Plan::default()
        },
    );
    assert_eq!(
        hand_len(&runner, P0),
        hand - 2,
        "REACH: the charm is imprinted"
    );

    let mut keys = keys.into_iter();
    // The chosen mode of a cast copy (None declines the cast), its target, and
    // the totals afterwards: dilemmas, P1's life lost, Seven indestructible.
    for (mode, target, faced, lost, indestructible) in [
        (Some(0), Some(TargetRef::Player(P1)), 1, 4, false),
        (Some(1), None, 2, 4, true),
        (None, None, 2, 4, true),
    ] {
        if runner.state().objects[&scepter].tapped {
            activate(&mut runner, keys.next().expect("an untapped Key"));
            drive(
                &mut runner,
                Plan {
                    targets: vec![TargetRef::Object(scepter)],
                    ..Plan::default()
                },
            );
        }
        activate(&mut runner, scepter);
        let record = drive(
            &mut runner,
            Plan {
                modes: mode.map(|mode| vec![mode]).into_iter().collect(),
                targets: target.into_iter().collect(),
                optional: vec![true, mode.is_some()],
                ..Plan::default()
            },
        );
        assert_eq!(
            record.optional_actors,
            vec![P0, P0],
            "REACH: the copy and the cast were both offered"
        );
        assert_eq!(
            record.mode_choosers,
            mode.map(|_| P0).into_iter().collect::<Vec<_>>(),
            "each copy that is cast asks its caster for a mode"
        );
        assert_eq!(dilemmas(&runner, P0), faced);
        assert_eq!(runner.life(P1), p1 - lost, "only the damage mode hits P1");
        assert_eq!(
            runner.state().objects[&seven].has_keyword(&Keyword::Indestructible),
            indestructible,
            "only the second copy's mode grants indestructible"
        );
        assert_eq!(hand_len(&runner, P0), hand - 2 + faced, "Seven's draws");
    }
    assert!(
        keys.next().is_none(),
        "REACH: both Keys untapped the Scepter"
    );
}

/// R9d — CR 702.172a (spree) and CR 702.183a (tiered): each of the two casts is
/// one dilemma, however many spree modes are chosen. The 2026-10-07 ruling:
/// "Spells with spree or tiered are modal spells."
#[test]
fn spree_and_tiered_spells_each_face_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let raid = scenario.add_real_card(P0, "Requisition Raid", Zone::Hand, db);
    let fire = scenario.add_real_card(P0, "Fire Magic", Zone::Hand, db);
    let ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    let bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    // {W} + {1} + {1} for the Raid. {R} + {2} for Fira, so Fire is payable too.
    float_mana(
        &mut scenario,
        P0,
        &[(ManaType::White, 3), (ManaType::Red, 3)],
    );
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    cast(&mut runner, raid);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![0, 2]],
            targets: vec![TargetRef::Object(ring), TargetRef::Player(P1)],
            ..Plan::default()
        },
    );
    assert_eq!(record.mode_choosers, vec![P0]);
    assert_eq!(runner.state().objects[&ring].zone, Zone::Graveyard);
    assert_eq!(
        plus_counters(&runner, bear),
        1,
        "REACH: both modes resolved"
    );
    assert_eq!(dilemmas(&runner, P0), 1, "two spree modes, one dilemma");
    cast(&mut runner, fire);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(record.mode_choosers, vec![P0], "P0 is asked for the tier");
    assert_eq!(
        runner.state().objects[&bear].damage_marked(Reader::Outside),
        2,
        "Fira deals 2 damage; Fire would deal 1"
    );
    assert_eq!(dilemmas(&runner, P0), 2, "the tier choice is one dilemma");
    // Both spells left; Seven drew for each.
    assert_eq!(hand_len(&runner, P0), hand - 2 + 2);
}

/// R10 — CR 734.1: a cast cancelled after the mode choice faces no dilemma
/// that is recorded, and its trigger never reaches the stack.
#[test]
fn a_cancelled_cast_records_no_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    // Two legal exile targets, so the target prompt is raised.
    scenario.add_creature(P1, "P1 Giant", 4, 4);
    scenario.add_creature(P1, "P1 Second Giant", 4, 4);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    cast(&mut runner, charm);
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("choose the exile mode");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "REACH: the exile mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    runner.act(GameAction::CancelCast).expect("cancel the cast");
    drive(&mut runner, Plan::default());
    assert_eq!(runner.state().objects[&charm].zone, Zone::Hand);
    assert_eq!(hand_len(&runner, P0), hand, "Seven never drew");
    assert_eq!(dilemmas(&runner, P0), 0);

    // Positive: recast with the draw mode faces the dilemma.
    cast(&mut runner, charm);
    drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(dilemmas(&runner, P0), 1);
    // The charm left the hand, drew two, and Seven drew exactly once (a trigger
    // leaked from the cancelled announcement would draw again).
    assert_eq!(hand_len(&runner, P0), hand - 1 + 2 + 1, "Seven drew once");
}

/// R10b — CR 602.2b + CR 734.1: an activated ability cancelled after its mode
/// choice faces no dilemma that is recorded, and its "whenever you face a
/// dilemma" trigger never reaches the stack.
#[test]
fn a_cancelled_activation_records_no_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let cankerbloom = scenario.add_real_card(P0, "Cankerbloom", Zone::Battlefield, db);
    // Two legal artifact targets (P0's Seven of Nine and P1's Sol Ring), so
    // the destroy-artifact mode raises its target prompt instead of
    // auto-targeting a single artifact.
    scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: cankerbloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Cankerbloom");
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("choose the destroy-artifact mode");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "REACH: the destroy-artifact mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the activation");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the cancelled activation returns to the priority window: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "the ability never reached the stack"
    );
    // The sacrifice is a commit-time cost, paid after the targets are chosen,
    // so nothing was sacrificed at the cancelled prompt.
    assert_eq!(
        runner.state().objects[&cankerbloom].zone,
        Zone::Battlefield,
        "the sacrifice cost was never paid"
    );
    assert_eq!(hand_len(&runner, P0), hand, "Seven never drew");
    assert_eq!(dilemmas(&runner, P0), 0);
    drive(&mut runner, Plan::default());

    // Positive: reactivate with the targetless proliferate mode (index 2);
    // that announcement reaches the stack, so the dilemma is recorded and
    // Seven drew once.
    runner
        .act(GameAction::ActivateAbility {
            source_id: cankerbloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("reactivate Cankerbloom");
    drive(
        &mut runner,
        Plan {
            modes: vec![vec![2]],
            ..Plan::default()
        },
    );
    assert_eq!(
        runner.state().objects[&cankerbloom].zone,
        Zone::Graveyard,
        "REACH: the sacrifice cost was paid this time"
    );
    assert_eq!(hand_len(&runner, P0), hand + 1, "Seven drew once");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R12 — CR 113.6m: Gabriel Lorca, Mirror Menace ("Whenever you face a
/// dilemma, you may pay {B}. If you do, return this card from your graveyard to
/// your hand.") works from the graveyard; paying the {B} taps the black source.
/// The charm's {W}{B}{G} and Lorca's {B} are the only payments on the board, so
/// accepting taps both Swamps (one for each {B}) while declining leaves exactly
/// one tapped. The unpayable counterpart is `lorca_cannot_pay_without_black_mana`.
#[test]
fn lorca_returns_from_the_graveyard_when_paid() {
    let Some(db) = shared_card_db() else { return };
    for accept in [true, false] {
        let mut scenario = board();
        let lorca = scenario.add_real_card(P0, "Gabriel Lorca, Mirror Menace", Zone::Graveyard, db);
        // Lorca's printed {B} in addition to Abzan Charm's {W}{B}{G}. Both black
        // sources are held by id so each payment's tap is asserted exactly.
        let lorca_swamp = scenario.add_basic_land(P0, ManaColor::Black);
        let plains = scenario.add_basic_land(P0, ManaColor::White);
        let charm_swamp = scenario.add_basic_land(P0, ManaColor::Black);
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let charm = scenario.add_real_card(P0, "Abzan Charm", Zone::Hand, db);
        let mut runner = scenario.build();
        cast(&mut runner, charm);
        let record = drive(
            &mut runner,
            Plan {
                modes: vec![vec![1]],
                optional: vec![accept],
                ..Plan::default()
            },
        );
        assert_eq!(record.optional_actors, vec![P0], "accept {accept}");
        let expected = if accept { Zone::Hand } else { Zone::Graveyard };
        assert_eq!(
            runner.state().objects[&lorca].zone,
            expected,
            "accept {accept}"
        );
        // REACH: the charm's payment tapped its {W} and {G} lands either way.
        assert!(
            runner.state().objects[&plains].tapped,
            "the charm's {{W}} was paid (accept {accept})"
        );
        assert!(
            runner.state().objects[&forest].tapped,
            "the charm's {{G}} was paid (accept {accept})"
        );
        // The charm's {B} tapped exactly one Swamp; the other is the only black
        // source left, so accepting taps it for Lorca's {B} and declining
        // leaves it untapped.
        let (lorca_tapped, charm_tapped) = (
            runner.state().objects[&lorca_swamp].tapped,
            runner.state().objects[&charm_swamp].tapped,
        );
        if accept {
            assert!(
                lorca_tapped && charm_tapped,
                "both Swamps are tapped: the charm's {{B}} and Lorca's {{B}}"
            );
        } else {
            assert!(
                lorca_tapped != charm_tapped,
                "exactly one Swamp is tapped when the payment is declined"
            );
        }
    }
}

/// R12b — CR 608.2d: with no black source anywhere (a Charming Prince {1}{W}
/// board), Lorca's "you may pay {B}" is an impossible optional payment, which
/// is declined without opening a choice window: no optional prompt is raised,
/// the dilemma is still faced (the Prince's mode choice), and the card stays in
/// the graveyard. Fails if the unpayable offer opened an `OptionalEffectChoice`
/// prompt (the drive records every optional actor) or returned the card anyway.
#[test]
fn lorca_cannot_pay_without_black_mana() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let lorca = scenario.add_real_card(P0, "Gabriel Lorca, Mirror Menace", Zone::Graveyard, db);
    // Charming Prince {1}{W}: the dilemma source needs no black mana.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let life = runner.life(P0);
    cast(&mut runner, prince);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(runner.life(P0), life + 3, "REACH: the gain mode resolved");
    assert_eq!(dilemmas(&runner, P0), 1, "REACH: the dilemma was faced");
    assert!(
        record.optional_actors.is_empty(),
        "no optional prompt was raised: {record:?}"
    );
    assert_eq!(
        runner.state().objects[&lorca].zone,
        Zone::Graveyard,
        "the card stays in the graveyard"
    );
}

/// R13 — the per-turn history clears at the start of the next turn (the
/// card-level reading is Captain Benjamin Sisko's, phase 4).
#[test]
fn the_dilemma_history_resets_each_turn() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    cast(&mut runner, charm);
    drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(dilemmas(&runner, P0), 1, "REACH");
    runner.advance_to_end_step();
    drive(&mut runner, Plan::default());
    runner.pass_both_players();
    for _ in 0..16 {
        if runner.state().active_player == P1 {
            break;
        }
        runner.pass_both_players();
    }
    assert_eq!(runner.state().active_player, P1, "REACH: P1's turn began");
    assert_eq!(dilemmas(&runner, P0), 0);
}

/// R14 + R16 — Jett Reno and Melkotian Adjudicator each get one +1/+1 counter
/// for one dilemma.
#[test]
fn counter_creatures_grow_once_per_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let jett = scenario.add_real_card(P0, "Jett Reno, Problem Solver", Zone::Battlefield, db);
    let melkotian = scenario.add_real_card(P0, "Melkotian Adjudicator", Zone::Battlefield, db);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    cast(&mut runner, charm);
    drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(plus_counters(&runner, jett), 1);
    assert_eq!(plus_counters(&runner, melkotian), 1);
}

/// R17 — Under CR 700.2b, the
/// triggered ability's controller chooses the mode; "at random" specifies how
/// the mode is selected, not who chooses (CR 700.2e is not engaged). So the
/// nonempty random draw faces one dilemma:
/// Seven of Nine draws once and the history records one dilemma, with no mode
/// prompt.
#[test]
fn random_modes_face_a_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let cult = scenario.add_real_card(P0, "Cult of Skaro", Zone::Battlefield, db);
    let seven = add_seven(&mut scenario, P0, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let p1 = runner.life(P1);
    let permanents = runner.state().battlefield.len();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(cult, engine::game::combat::AttackTarget::Player(P1))])
        .expect("Cult of Skaro attacks");
    let record = drive(&mut runner, Plan::default());
    assert!(
        record.mode_choosers.is_empty(),
        "no mode prompt: {record:?}"
    );
    // Thay counters the artifact creature (Seven); Sec makes a Dalek; Jast
    // drains each opponent. Caan, the remaining mode, draws two.
    let thay = plus_counters(&runner, seven) > 0;
    let sec = runner.state().battlefield.len() > permanents;
    let jast = runner.life(P1) == p1 - 4;
    let other_modes = [thay, sec, jast].into_iter().filter(|&m| m).count();
    assert!(other_modes <= 1, "REACH: at most one random mode resolved");
    let caan_draw = if other_modes == 0 { 2 } else { 0 };
    assert_eq!(
        hand_len(&runner, P0),
        hand + caan_draw + 1,
        "the random mode resolved and Seven drew exactly one"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R21 — Tell Me What You See: "Whenever you face a dilemma, you may return
/// this enchantment to its owner's hand." This row witnesses the bounce after
/// an ordinary cast's mode choice.
#[test]
fn tell_me_what_you_see_may_return_to_hand() {
    let Some(db) = shared_card_db() else { return };
    for accept in [true, false] {
        let mut scenario = board();
        let tell_me = scenario.add_real_card(P0, "Tell Me What You See", Zone::Battlefield, db);
        let charm = add_abzan_charm(&mut scenario, db);
        let mut runner = scenario.build();
        cast(&mut runner, charm);
        let record = drive(
            &mut runner,
            Plan {
                modes: vec![vec![1]],
                optional: vec![accept],
                ..Plan::default()
            },
        );
        assert_eq!(record.optional_actors, vec![P0]);
        let expected = if accept {
            Zone::Hand
        } else {
            Zone::Battlefield
        };
        let zone = runner
            .state()
            .objects
            .values()
            .find(|object| object.name == "Tell Me What You See")
            .map(|object| object.zone);
        assert_eq!(zone, Some(expected), "accept {accept} ({tell_me:?})");
    }
}

/// R5b — "as you choose one or more modes": choosing zero modes for "Choose up
/// to two" faces no dilemma. Positive: the same turn's Abzan Charm does.
#[test]
fn zero_modes_face_no_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    // Call Damage Control {1}{G}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let call = scenario.add_real_card(P0, "Call Damage Control", Zone::Hand, db);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    cast(&mut runner, call);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![]],
            ..Plan::default()
        },
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0],
        "REACH: the mode prompt was raised"
    );
    assert_eq!(hand_len(&runner, P0), hand - 1, "Seven did not draw");
    assert_eq!(dilemmas(&runner, P0), 0);

    cast(&mut runner, charm);
    drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R18 — a modal spell cast during another ability's resolution (Chaos Wand's
/// free cast) faces one dilemma, recorded once. Measured: this cast's events do
/// not pass through the resolution's action scan, so this row pins the
/// end-to-end count.
#[test]
fn a_free_cast_during_resolution_records_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let wand = scenario.add_real_card(P0, "Chaos Wand", Zone::Battlefield, db);
    // Chaos Wand's activation costs {4}.
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let charm = scenario.add_real_card(P1, "Abzan Charm", Zone::Library, db);
    let mut runner = scenario.build();
    // `add_real_card` appends to the library (the bottom); Chaos Wand exiles
    // from the top, so re-seat the charm at index 0.
    let library = runner.state_mut().library_of_mut(P1);
    library.retain(|&object| object != charm);
    library.push_front(charm);
    let hand = hand_len(&runner, P0);
    let life = runner.life(P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: wand,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Chaos Wand");
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            optional: vec![true],
            ..Plan::default()
        },
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0],
        "REACH: the free cast chose modes"
    );
    assert_eq!(runner.life(P0), life - 2, "REACH: the charm resolved");
    assert_eq!(
        hand_len(&runner, P0),
        hand + 2 + 1,
        "the charm drew two, Seven one"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R1b — ruling "It doesn't matter if that spell or ability goes on to resolve
/// or not": a modal spell that is
/// countered after its modes were chosen still faced its dilemma. Abzan Charm's
/// draw mode is countered by Counterspell; Seven of Nine still draws once (its
/// trigger sits above the charm and resolves even though the charm does not),
/// the history holds one dilemma, and the charm's own draw and life loss never
/// happen. Fails if the dilemma were recorded only when the spell resolves.
#[test]
fn a_countered_modal_spell_still_faced_its_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let charm = add_abzan_charm(&mut scenario, db);
    // Counterspell {U}{U}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let counterspell = scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let life = runner.life(P0);
    cast(&mut runner, charm);
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the draw mode");
    cast(&mut runner, counterspell);
    drive(
        &mut runner,
        Plan {
            targets: vec![TargetRef::Object(charm)],
            ..Plan::default()
        },
    );
    assert_eq!(
        runner.state().objects[&charm].zone,
        Zone::Graveyard,
        "REACH: the charm was countered"
    );
    assert_eq!(
        runner.life(P0),
        life,
        "REACH: the charm's life loss never happened"
    );
    // The charm and Counterspell left the hand; Seven drew once; the charm drew nothing.
    assert_eq!(hand_len(&runner, P0), hand - 2 + 1);
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R4b — CR 602.2b + CR 734.1 (positive path): an activated modal ability whose
/// chosen mode needs a target (Cankerbloom's "Destroy target artifact", two
/// legal artifacts so the target prompt is raised) faces one dilemma once it is
/// on the stack; Seven of Nine's trigger fires exactly once. The cancelled
/// counterpart is `a_cancelled_activation_records_no_dilemma`.
#[test]
fn a_targeted_modal_activation_faces_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let cankerbloom = scenario.add_real_card(P0, "Cankerbloom", Zone::Battlefield, db);
    let sol_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: cankerbloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Cankerbloom");
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![0]],
            targets: vec![TargetRef::Object(sol_ring)],
            ..Plan::default()
        },
    );
    assert_eq!(record.mode_choosers, vec![P0]);
    assert_eq!(
        runner.state().objects[&sol_ring].zone,
        Zone::Graveyard,
        "REACH: the targeted mode resolved"
    );
    assert_eq!(hand_len(&runner, P0), hand + 1, "Seven drew exactly one");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// Casts Charming Prince from P0's hand and answers its enters trigger's mode
/// prompt with its third mode ("Exile another target creature you own"). P0 owns
/// two Bears and Seven of Nine besides the Prince, so the mode raises a target
/// prompt. Returns the runner at that `TriggerTargetSelection` prompt, the
/// Prince, Seven of Nine, the first Bear and P0's hand size before the cast.
fn prince_exile_mode_at_target_prompt(
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, usize) {
    let mut scenario = board();
    let seven = add_seven(&mut scenario, P0, db);
    let bear = scenario.add_creature(P0, "Owned Bear A", 2, 2).id();
    scenario.add_creature(P0, "Owned Bear B", 2, 2);
    // Charming Prince {1}{W}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    cast(&mut runner, prince);
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority so the Prince resolves");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { player: P0, .. }
        ),
        "REACH: the enters trigger asks P0 for its modes: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .expect("choose the exile mode");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "REACH: the exile mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    (runner, prince, seven, bear, hand)
}

/// R5c — CR 603.3c + CR 603.2 (construction span): while a modal trigger's
/// targeted mode still waits for its target, the entry under construction is
/// alone on the stack. The dilemma observer (Seven of Nine) has not been put
/// above that half-built entry and has not drawn; the precedent is the
/// target-lock events of `trigger_construction_target_events.rs`, which are held
/// until the construction ends. Charming Prince's exile mode with three legal
/// targets (two Bears and Seven of Nine).
#[test]
fn a_modal_trigger_waiting_for_its_target_has_no_observer_above_it() {
    let Some(db) = shared_card_db() else { return };
    let (runner, prince, seven, _bear, hand) = prince_exile_mode_at_target_prompt(db);
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        sources,
        vec![prince],
        "only the Prince's trigger under construction is on the stack"
    );
    assert_eq!(hand_len(&runner, P0), hand - 1, "Seven has not drawn yet");
    // CR 603.2: the dilemma was faced
    // at the mode choice, so Seven's observer has already triggered; it waits in
    // the deferred queue, not on the stack, until the construction completes.
    let queued: Vec<ObjectId> = runner
        .state()
        .deferred_triggers
        .iter()
        .map(|context| context.pending.source_id)
        .collect();
    assert_eq!(
        queued,
        vec![seven],
        "Seven's observer triggered at the mode choice and waits unplaced"
    );
}

const P2: PlayerId = PlayerId(2);
/// The fourth seat of the deferred-sibling boards: the observer whose cast
/// trigger stays queued behind Bothersome Quasit's prompt.
const P3: PlayerId = PlayerId(3);

/// T1 — CR 603.2 + CR 800.4a: P0
/// controls P2's Seven of Nine through Control Magic. P0's Charming Prince
/// trigger chooses its exile mode, which is the dilemma and triggers Seven
/// right then; the mode's target prompt is still open when P2 concedes and Seven
/// leaves the game with its owner. The already-triggered observer (CR 113.7a)
/// still goes on the stack above the Prince's trigger and P0 draws exactly once.
/// Fails if the observer were matched only at the target answer, after Seven is gone.
#[test]
fn a_conceding_owner_of_a_dilemma_observer_cannot_miss_a_targeted_modal_trigger() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let seven = scenario.add_real_card(P2, "Seven of Nine", Zone::Battlefield, db);
    let magic = scenario.add_real_card(P0, "Control Magic", Zone::Battlefield, db);
    let bear = scenario.add_creature(P0, "Owned Bear A", 2, 2).id();
    scenario.add_creature(P0, "Owned Bear B", 2, 2);
    // Charming Prince {1}{W}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.objects.get_mut(&magic).unwrap().attached_to = Some(seven.into());
        state
            .objects
            .get_mut(&seven)
            .unwrap()
            .attachments
            .push(magic);
        state.layers_dirty.mark_full();
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&seven].controller,
        P0,
        "REACH: P0 controls P2's Seven of Nine"
    );
    let hand = hand_len(&runner, P0);
    cast(&mut runner, prince);
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority so the Prince resolves");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { player: P0, .. }
        ),
        "REACH: the enters trigger asks P0 for its modes: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .expect("choose the exile mode");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "REACH: the exile mode asks P0 for its target: {:?}",
        runner.state().waiting_for
    );
    let stack_sources = |runner: &GameRunner| -> Vec<ObjectId> {
        runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .collect()
    };
    let queued_contexts = |runner: &GameRunner| -> Vec<(ObjectId, PlayerId)> {
        runner
            .state()
            .deferred_triggers
            .iter()
            .map(|context| (context.pending.source_id, context.pending.controller))
            .collect()
    };
    assert_eq!(stack_sources(&runner), vec![prince]);
    assert_eq!(
        queued_contexts(&runner),
        vec![(seven, P0)],
        "Seven's observer was matched at the mode choice"
    );

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(runner.state().players[2].is_eliminated);
    assert!(!runner.state().players[0].is_eliminated);
    assert!(!runner.state().players[1].is_eliminated);
    assert_ne!(
        runner.state().objects[&seven].zone,
        Zone::Battlefield,
        "CR 800.4a: Seven left the game with its owner"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "the prompt survives the concession: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(stack_sources(&runner), vec![prince]);
    assert_eq!(queued_contexts(&runner), vec![(seven, P0)]);

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choose the first Bear");
    assert_eq!(
        stack_sources(&runner),
        vec![prince, seven],
        "Seven's trigger, exactly once, above the Prince's"
    );
    assert_eq!(hand_len(&runner, P0), hand - 1, "nothing drawn yet");
    drive(&mut runner, Plan::default());
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Exile,
        "REACH: the exile mode resolved"
    );
    assert_eq!(hand_len(&runner, P0), hand, "Seven drew exactly once");
    assert_eq!(dilemmas(&runner, P0), 1);
    assert!(runner.state().stack.is_empty());
}

/// F1 — CR 603.3d + CR 800.4a: P0's Grenzo, Havoc Raiser trigger
/// chooses its Goad mode — the dilemma — and is still choosing the target when
/// P1, whose creatures are the only legal targets, concedes. Every legal choice
/// is gone, so the half-built trigger is removed from the stack (CR 603.3d);
/// the dilemma P0 faced stays in history, and Seven of Nine's observer, queued
/// at the mode choice, still goes on the stack and draws exactly once. Play
/// resumes instead of stranding the target prompt.
#[test]
fn a_conceding_target_owner_drops_the_trigger_and_keeps_the_dilemma_and_draw() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let seven = scenario.add_real_card(P0, "Seven of Nine", Zone::Battlefield, db);
    let grenzo = scenario.add_real_card(P0, "Grenzo, Havoc Raiser", Zone::Battlefield, db);
    let attacker = scenario.add_creature(P0, "Synthetic Attacker", 2, 2).id();
    // Two legal Goad targets so the mode raises a real prompt (one auto-resolves).
    let foe_bear = scenario.add_creature(P1, "Foe Bear", 2, 2).id();
    let foe_wolf = scenario.add_creature(P1, "Foe Wolf", 3, 1).id();
    scenario.with_library_top(P1, &["Top Card"]);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare attackers");
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                runner
                    .act(GameAction::OrderTriggers { order: vec![0] })
                    .or_else(|_| runner.act(GameAction::OrderTriggers { order: vec![] }))
                    .expect("order triggers");
            }
            WaitingFor::AbilityModeChoice { .. } | WaitingFor::ModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![0] })
                    .expect("select Grenzo's Goad mode");
            }
            WaitingFor::TriggerTargetSelection { .. } => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward combat damage");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("no blocks");
            }
            other => panic!("unexpected prompt before the Goad target: {other:?}"),
        }
    }
    let stack_sources = |runner: &GameRunner| -> Vec<ObjectId> {
        runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .collect()
    };
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "REACH: Grenzo's Goad mode asks P0 for its target: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(stack_sources(&runner), vec![grenzo]);
    assert!(
        runner
            .state()
            .deferred_triggers
            .iter()
            .any(|context| context.pending.source_id == seven),
        "REACH: Seven's observer was matched at the mode choice and waits unplaced"
    );
    assert_eq!(
        dilemmas(&runner, P0),
        0,
        "the history is written at placement, not at the mode choice"
    );
    let hand = hand_len(&runner, P0);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the target prompt is open");
    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P2.0 as usize].is_eliminated);
    for foe in [foe_bear, foe_wolf] {
        assert_ne!(
            runner.state().objects[&foe].zone,
            Zone::Battlefield,
            "CR 800.4a: the departed player's creatures left the game"
        );
    }
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "the unanswerable target prompt must not survive: {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "CR 510.3 + CR 117.5: the dropped construction still owes the combat damage step's priority to the active seat P0: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().pending_trigger.is_none(),
        "the half-built Grenzo entry's construction cursor is released"
    );
    assert!(runner.state().pending_trigger_entry.is_none());
    assert!(
        !stack_sources(&runner).contains(&grenzo),
        "CR 603.3d: Grenzo's trigger was removed from the stack, got {:?}",
        stack_sources(&runner)
    );
    assert!(
        stack_sources(&runner).contains(&seven),
        "the queued dilemma observer was placed before priority, got {:?}",
        stack_sources(&runner)
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "the dilemma P0 faced at the mode choice is not undone"
    );

    drive(&mut runner, Plan::default());
    assert!(runner.state().stack.is_empty());
    assert_eq!(hand_len(&runner, P0), hand + 1, "Seven drew exactly once");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// F4-T — CR 601.2c + CR 603.3d + CR 800.4a: Grenzo, Havoc Raiser's
/// combat-damage trigger chooses its Goad mode and is still choosing its target
/// when P2 concedes. P1's two legal targets were Bears P1 controlled but P2
/// owned (P1's two Control Magics); those leave the game with P2, while the
/// third Bear — owned by P1 and controlled by P2 through P2's Control Magic —
/// reverts to P1 and becomes the only legal choice. The live prompt must be
/// rebuilt against the surviving board. With the fix reverted it offers the two
/// dead Bears and rejects the returned one ("Illegal target selected").
/// Melkotian Adjudicator's observer puts exactly one +1/+1 counter on it.
#[test]
fn a_conceding_owner_rebuilds_the_trigger_target_prompt_around_the_returned_bear() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    // Every Aura below drives the real entry pipeline, so it must enter while
    // exactly one creature is on the battlefield: CR 303.4f auto-attaches the
    // sole legal host, whereas several hosts pause on a host choice that
    // `scenario_db` refuses. All three Control Magics therefore enter before
    // the second and third Bears; the intended pairings are rebuilt after
    // `build`.
    let foe_bear = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    // P1 controls two Bears owned by P2 through P1's two Control Magics; those
    // are Grenzo's two legal Goad targets before the concession.
    let control_foe_bear = scenario.add_real_card(P1, "Control Magic", Zone::Battlefield, db);
    let control_foe_bear_two = scenario.add_real_card(P1, "Control Magic", Zone::Battlefield, db);
    // The third Bear is owned by P1 and controlled by P2; it is not a legal
    // Goad target before the concession and reverts to P1 when P2 leaves.
    let control_returned = scenario.add_real_card(P2, "Control Magic", Zone::Battlefield, db);
    let foe_bear_two = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let returned = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let grenzo = scenario.add_real_card(P0, "Grenzo, Havoc Raiser", Zone::Battlefield, db);
    let melkotian = scenario.add_real_card(P0, "Melkotian Adjudicator", Zone::Battlefield, db);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        // The three Auras entered while `foe_bear` was the sole legal host, so
        // CR 303.4f attached all of them to it. Drop those entry-time host
        // lists, then wire the intended pairings in both directions.
        for host in [foe_bear, foe_bear_two, returned] {
            state.objects.get_mut(&host).unwrap().attachments.clear();
        }
        for (aura, creature) in [
            (control_foe_bear, foe_bear),
            (control_foe_bear_two, foe_bear_two),
            (control_returned, returned),
        ] {
            state.objects.get_mut(&aura).unwrap().attached_to = Some(creature.into());
            state
                .objects
                .get_mut(&creature)
                .unwrap()
                .attachments
                .push(aura);
        }
        state.layers_dirty.mark_full();
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&foe_bear].controller, P1);
    assert_eq!(runner.state().objects[&foe_bear_two].controller, P1);
    assert_eq!(runner.state().objects[&returned].controller, P2);
    assert_eq!(runner.state().objects[&returned].zone, Zone::Battlefield);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(grenzo, AttackTarget::Player(P1))])
        .expect("declare Grenzo as an attacker");
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::AbilityModeChoice { .. } | WaitingFor::ModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![0] })
                    .expect("select Grenzo's Goad mode");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("no blocks");
            }
            WaitingFor::TriggerTargetSelection { .. } => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward combat damage");
            }
            other => panic!("unexpected prompt before the Goad target: {other:?}"),
        }
    }
    let legal_before = match runner.state().waiting_for.clone() {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(player, P0);
            target_slots[selection.current_slot].legal_targets.clone()
        }
        other => panic!("REACH: Grenzo's Goad mode asks P0 for its target: {other:?}"),
    };
    assert!(legal_before.contains(&TargetRef::Object(foe_bear)));
    assert!(legal_before.contains(&TargetRef::Object(foe_bear_two)));
    assert_eq!(
        legal_before.len(),
        2,
        "REACH: exactly the two P1-controlled Bears were legal"
    );
    assert_eq!(plus_counters(&runner, melkotian), 0);

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while the target prompt is open");
    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    for foe in [foe_bear, foe_bear_two] {
        assert_ne!(
            runner.state().objects[&foe].zone,
            Zone::Battlefield,
            "CR 800.4a: P2's Bears left the game with their owner"
        );
    }
    assert_eq!(
        runner.state().objects[&returned].controller,
        P1,
        "CR 800.4a: P2's control effect ended and the Bear reverted to its owner"
    );
    assert_eq!(runner.state().objects[&returned].zone, Zone::Battlefield);

    let legal_after = match runner.state().waiting_for.clone() {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(player, P0, "the rebuilt prompt is still P0's");
            target_slots[selection.current_slot].legal_targets.clone()
        }
        other => panic!("the rebuilt prompt must survive the concession: {other:?}"),
    };
    assert_eq!(
        legal_after,
        vec![TargetRef::Object(returned)],
        "one legal choice does not auto-select; the returned Bear is the only legal target"
    );
    assert_eq!(
        plus_counters(&runner, melkotian),
        0,
        "the dilemma observer has not resolved yet"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(returned)),
        })
        .expect("choose the returned Bear");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == grenzo),
        "REACH: the rebuilt target completed the construction"
    );
    drive(&mut runner, Plan::default());
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        plus_counters(&runner, melkotian),
        1,
        "Melkotian Adjudicator's dilemma observer resolved exactly once"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// F4 — CR 603.3d + CR 601.2c + CR 700.2f: Vindictive Lich's death trigger
/// chooses two modes, each "target opponent"; the card's printed "Each mode
/// must target a different player" requires the two modes' targets to be
/// different players. P2 leaves the game while the trigger is still choosing
/// targets; every required slot still has P1 as a legal target, but no complete
/// assignment can give two different players, so the half-built ability is
/// removed from the stack (CR 603.3d) instead of stranding the prompt. The
/// dilemma P0 faced at the mode choice stays in history exactly once,
/// Melkotian Adjudicator's observer puts exactly one +1/+1 counter on it, and
/// play resumes at priority.
#[test]
fn a_conceding_target_owner_drops_a_trigger_with_no_legal_target_combination() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, p2] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let melkotian = scenario.add_real_card(P0, "Melkotian Adjudicator", Zone::Battlefield, db);
    let lich = scenario.add_real_card(P0, "Vindictive Lich", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    // The bolt kills P0's own Lich (4/1, three damage), triggering "When this
    // creature dies, choose one or more. Each mode must target a different
    // player."
    cast(&mut runner, bolt);
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(lich)),
                    })
                    .expect("bolt the Lich");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::AbilityModeChoice { .. } | WaitingFor::ModeChoice { .. } => {
                // Mode 1 = "target opponent discards two cards", mode 2 =
                // "target opponent loses 5 life" (printed order, fixture).
                runner
                    .act(GameAction::SelectModes {
                        indices: vec![1, 2],
                    })
                    .expect("choose the discard and life-loss modes");
            }
            WaitingFor::TriggerTargetSelection { .. } => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the Lich's death trigger");
            }
            other => panic!("unexpected prompt before the Lich's target prompt: {other:?}"),
        }
    }
    let prompt = runner.state().waiting_for.clone();
    match &prompt {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(
                target_slots.len(),
                2,
                "the two chosen modes each need a target"
            );
            // Each slot is individually answerable by either opponent; there is
            // simply no combination that gives each mode a different one.
            let current = &target_slots[selection.current_slot].legal_targets;
            assert!(current.contains(&TargetRef::Player(P1)));
            assert!(current.contains(&TargetRef::Player(p2)));
        }
        other => panic!("REACH: the Lich's trigger asks P0 for its two targets, got {other:?}"),
    }
    let lich_entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == lich)
        .map(|entry| entry.id)
        .expect("the mid-construction Lich trigger is on the stack");
    assert_eq!(
        dilemmas(&runner, P0),
        0,
        "the history is written at placement, not at the mode choice"
    );
    assert_eq!(plus_counters(&runner, melkotian), 0);

    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while the target prompt is open");
    assert!(runner.state().players[p2.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P1.0 as usize].is_eliminated);
    assert!(
        !runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == lich_entry),
        "CR 603.3d: no legal target combination remained, so the trigger left the stack"
    );
    assert!(
        runner.state().pending_trigger.is_none(),
        "the half-built Lich entry's construction cursor is released"
    );
    assert!(runner.state().pending_trigger_entry.is_none());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "CR 117.3b: the dropped construction still owes priority to the active seat P0: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "the dilemma P0 faced at the mode choice is not undone"
    );
    assert_eq!(
        runner.life(P1),
        p1_life,
        "the dropped trigger resolved neither chosen mode"
    );

    drive(&mut runner, Plan::default());
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        plus_counters(&runner, melkotian),
        1,
        "Melkotian Adjudicator's dilemma observer resolved exactly once"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// F4a — CR 603.3d + CR 601.2c + CR 700.2f + CR 800.4a: Vindictive Lich's death
/// trigger chooses the discard and life-loss modes, each "target opponent", with
/// the printed "Each mode must target a different player" constraint. P3 is
/// selected for the first mode and then concedes. P1 and P2 still admit a
/// complete assignment (two different players), so the stale prefix must not
/// decide unanswerability: the prompt is rebuilt from slot 0 around the
/// surviving players and P0 finishes by targeting P1 and P2, after which the
/// trigger sits on the stack with both targets. Fails if the stale P3 prefix is
/// treated as proof that no legal assignment exists and the trigger is removed.
#[test]
fn a_conceding_first_lich_target_rebuilds_the_prompt_and_keeps_the_trigger() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let p3 = PlayerId(3);
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, p2, p3] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let lich = scenario.add_real_card(P0, "Vindictive Lich", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();

    cast(&mut runner, bolt);
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(lich)),
                    })
                    .expect("bolt the Lich");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::AbilityModeChoice { .. } | WaitingFor::ModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes {
                        indices: vec![1, 2],
                    })
                    .expect("choose the discard and life-loss modes");
            }
            WaitingFor::TriggerTargetSelection { .. } => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the Lich's death trigger");
            }
            other => panic!("unexpected prompt before the Lich's target prompt: {other:?}"),
        }
    }
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(target_slots.len(), 2);
            assert_eq!(selection.current_slot, 0);
        }
        other => panic!("REACH: the Lich asks P0 for its first target, got {other:?}"),
    }
    let lich_entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == lich)
        .map(|entry| entry.id)
        .expect("the mid-construction Lich trigger is on the stack");

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(p3)),
        })
        .expect("choose P3 for the first mode");
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection { selection, .. } => {
            assert_eq!(selection.selected_slots, vec![Some(TargetRef::Player(p3))]);
            assert_eq!(selection.current_slot, 1);
        }
        other => panic!("REACH: the second target slot is open, got {other:?}"),
    }

    runner
        .act(GameAction::Concede { player_id: p3 })
        .expect("P3 concedes while the second target slot is open");
    assert!(runner.state().players[p3.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[p2.0 as usize].is_eliminated);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "three players remain"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == lich_entry),
        "a legal assignment (P1 and P2) remains, so the trigger is not removed"
    );
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(
                selection.current_slot, 0,
                "the stale P3 prefix restarts the rebuilt walk at slot 0"
            );
            assert!(selection.selected_slots.is_empty());
            assert_eq!(target_slots.len(), 2);
            assert!(
                target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Player(P1))
                    && target_slots[0]
                        .legal_targets
                        .contains(&TargetRef::Player(p2)),
                "the rebuilt first slot offers both surviving opponents: {:?}",
                target_slots[0].legal_targets
            );
            assert!(
                !target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Player(p3)),
                "the departed player is no longer a legal target"
            );
        }
        other => panic!("REACH: the prompt was rebuilt around P1 and P2, got {other:?}"),
    }

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("choose P1 for the first mode");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(p2)),
        })
        .expect("choose P2 for the second mode");

    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == lich_entry)
        .expect("the completed trigger stays on the stack");
    let ability = entry.ability().expect("the trigger carries its ability");
    // CR 700.2f + CR 601.2c: each mode has its own targeting requirement, so
    // the second mode's target lives on the sub-ability chain, not the root's
    // `targets`.
    assert_eq!(
        flatten_targets_in_chain(ability),
        vec![TargetRef::Player(P1), TargetRef::Player(p2)],
        "the two chosen modes target two different surviving players"
    );
    assert!(
        runner.state().pending_trigger.is_none(),
        "the construction cursor is released once the trigger completes"
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "the dilemma faced at the mode choice is recorded once at placement"
    );
}

/// R5d — CR 603.3c + ruling "An ability that triggers whenever a
/// player faces a dilemma will resolve before the spell or ability that caused
/// it to trigger": once the target is chosen the stack is the Prince's trigger
/// with Seven of Nine's trigger above it, Seven resolves first (its draw
/// happens while the Bear is still on the battlefield), the dilemma is faced
/// exactly once, and the delayed-return trigger of the Prince's mode places no
/// second dilemma.
#[test]
fn a_targeted_modal_trigger_faces_one_dilemma_and_its_observer_resolves_first() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, prince, seven, bear, hand) = prince_exile_mode_at_target_prompt(db);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choose the first Bear");
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        sources,
        vec![prince, seven],
        "REACH: the Prince's trigger, with Seven's dilemma trigger above it"
    );
    runner.pass_both_players();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "REACH: exactly Seven's trigger resolved"
    );
    assert_eq!(
        hand_len(&runner, P0),
        hand,
        "Seven's draw resolved first (the Prince left the hand, Seven drew one)"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "the Prince's trigger has not resolved yet"
    );
    drive(&mut runner, Plan::default());
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Exile,
        "REACH: the exile mode resolved"
    );
    assert_eq!(hand_len(&runner, P0), hand, "Seven drew exactly once");
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R22 — CR 700.2b + CR 603.3c:
/// Panharmonicon ("If an artifact or creature entering causes a triggered
/// ability of a permanent you control to trigger, that ability triggers an
/// additional time.") doubles Charming Prince's enters trigger into two separate
/// triggered abilities, and the per-turn count "counts the number of spells
/// and/or abilities the player has chosen one or more modes for that turn", so
/// each instance's own mode choice faces its own dilemma: two prompts, two
/// records, two Seven of Nine draws from one entering event. Fails if the
/// doubled batch were counted as one dilemma, or if the second instance never
/// reached its mode choice.
#[test]
fn two_modal_triggers_in_one_batch_each_face_a_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    scenario.add_real_card(P0, "Panharmonicon", Zone::Battlefield, db);
    // Charming Prince {1}{W}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let life = runner.life(P0);
    cast(&mut runner, prince);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1], vec![1]],
            ..Plan::default()
        },
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0, P0],
        "REACH: both doubled triggers asked for their modes"
    );
    assert_eq!(runner.life(P0), life + 6, "REACH: both gain modes resolved");
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1 + 2,
        "Seven drew exactly twice"
    );
    assert!(
        runner.state().stack.is_empty(),
        "REACH: the batch resolved to an empty stack"
    );
    assert_eq!(dilemmas(&runner, P0), 2);
}

/// R22b — CR 700.2b + CR 603.3c + CR 700.2c: the same doubled batch with the
/// first Prince instance on the targeted mode ("Exile another target creature
/// you own", answered through the `TriggerTargetSelection` prompt) and the
/// second on "You gain 3 life". The first construction's span is released
/// after its own drain, so both Prince instances sit below both Seven triggers:
/// the first Seven draw resolves while the first Bear is still on the battlefield.
/// Fails if the deferred sibling were placed above the observers, or if either
/// construction recorded no dilemma.
#[test]
fn two_modal_triggers_first_targeted_each_face_a_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let seven = add_seven(&mut scenario, P0, db);
    let bear = scenario.add_creature(P0, "Owned Bear A", 2, 2).id();
    scenario.add_creature(P0, "Owned Bear B", 2, 2);
    scenario.add_real_card(P0, "Panharmonicon", Zone::Battlefield, db);
    // Charming Prince {1}{W}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let life = runner.life(P0);
    cast(&mut runner, prince);
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::AbilityModeChoice { .. } => break,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority so the Prince resolves");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { player: P0, .. }
        ),
        "REACH: the first doubled trigger asks P0 for its modes: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .expect("choose the exile mode on the first trigger");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "REACH: the exile mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choose the first Bear");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { player: P0, .. }
        ),
        "REACH: the second doubled trigger asks P0 for its modes: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the gain mode on the second trigger");
    assert_eq!(dilemmas(&runner, P0), 2);
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        sources,
        vec![prince, prince, seven, seven],
        "both Prince triggers below both Seven triggers"
    );
    runner.pass_both_players();
    assert_eq!(
        hand_len(&runner, P0),
        hand,
        "REACH: the top of the stack was Seven's draw"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "the first Bear survives the first Seven trigger"
    );
    drive(&mut runner, Plan::default());
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Exile,
        "REACH: the targeted mode resolved"
    );
    assert_eq!(runner.life(P0), life + 3, "REACH: the gain mode resolved");
    assert_eq!(
        hand_len(&runner, P0),
        hand + 1,
        "Seven drew exactly twice, the Prince left the hand"
    );
    assert_eq!(dilemmas(&runner, P0), 2);
    assert!(
        runner.state().stack.is_empty(),
        "REACH: the batch resolved to an empty stack"
    );
}

/// R1c — CR 601.2b + CR 700.2a + CR 700.2c: Abzan Charm ("Choose one —
/// • Exile target creature with power 3 or greater. • You draw two cards and
/// you lose 2 life. • Distribute two +1/+1 counters among one or two target
/// creatures.") cast to completion on its targeted mode faces exactly one
/// dilemma: Seven of Nine draws once
/// while the charm exiles the chosen Giant and leaves the other alone. Fails if
/// a targeted modal spell recorded no dilemma, or one per prompt (mode plus
/// target).
#[test]
fn a_modal_spell_with_a_targeted_mode_faces_one_dilemma_when_cast_to_completion() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    // Two legal exile targets, so the mode raises its target prompt.
    let giant = scenario.add_creature(P1, "P1 Giant", 4, 4).id();
    let second_giant = scenario.add_creature(P1, "P1 Second Giant", 4, 4).id();
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    cast(&mut runner, charm);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![0]],
            targets: vec![TargetRef::Object(giant)],
            ..Plan::default()
        },
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0],
        "REACH: the charm's mode prompt was answered"
    );
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Exile,
        "REACH: the targeted mode resolved"
    );
    assert_eq!(
        runner.state().objects[&second_giant].zone,
        Zone::Battlefield,
        "only the chosen target was exiled"
    );
    assert!(
        runner.state().stack.is_empty(),
        "REACH: the stack emptied at priority"
    );
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1 + 1,
        "Seven drew exactly once"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R5e — CR 603.3c + CR 700.2b + CR 700.2c: Elim Garak, Simple Tailor
/// ("Whenever you face a dilemma, each opponent loses 2 life and you gain 2
/// life.") is the only other creature P0 owns, so the Prince's "Exile another
/// target creature you own" mode has exactly one legal target and the engine
/// auto-selects it: no `TriggerTargetSelection` prompt, the construction still
/// faces its one dilemma, and per the ruling "An ability that triggers
/// whenever a player faces a dilemma will resolve before the spell or ability
/// that caused it to trigger" Garak's trigger resolves (P1 −2, P0 +2) while
/// Garak is still on the battlefield — the Prince's trigger exiles him
/// afterwards. Fails if the auto-targeted construction skipped the dilemma
/// record, or if the observer resolved only after the ability that caused it.
#[test]
fn a_modal_trigger_with_a_single_legal_target_faces_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let garak = scenario.add_real_card(P0, "Elim Garak, Simple Tailor", Zone::Battlefield, db);
    // Charming Prince {1}{W}.
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let lives = (runner.life(P0), runner.life(P1));
    cast(&mut runner, prince);
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority so the Prince resolves");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { player: P0, .. }
        ),
        "REACH: the enters trigger asks P0 for its modes: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .expect("choose the exile mode");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "the single legal target was auto-selected: {:?}",
        runner.state().waiting_for
    );
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        sources,
        vec![prince, garak],
        "REACH: the Prince's trigger with Garak's dilemma trigger above it"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
    runner.pass_both_players();
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (lives.0 + 2, lives.1 - 2),
        "REACH: Garak's trigger resolved first, applied once"
    );
    assert_eq!(
        runner.state().objects[&garak].zone,
        Zone::Battlefield,
        "the Prince's trigger has not resolved yet"
    );
    drive(&mut runner, Plan::default());
    assert_eq!(
        runner.state().objects[&garak].zone,
        Zone::Exile,
        "REACH: the exile mode resolved"
    );
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (lives.0 + 2, lives.1 - 2),
        "Garak's effect applied exactly once"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R5f — CR 715.3a + CR 700.2b + CR 603.3c: Summon: Magus Sisters ("I, II,
/// III — Choose one at random — • Combine Powers! — Put three +1/+1 counters on
/// target creature. • Defense! — Put a shield counter on target creature. You
/// gain 3 life. • Fight! — This creature fights up to one target creature an
/// opponent controls.") enters with its first lore counter and chapter I draws
/// a mode through the seeded RNG. The P1 Bear is a legal target of every drawn
/// mode (the fight mode's "up to one" slot holds both the empty and the Bear
/// assignment, so no mode auto-selects), so whichever mode the fixed scenario
/// seed draws, the half-built chapter entry waits alone on the stack with no
/// Seven of Nine trigger above it and no dilemma recorded; the record and the
/// observer arrive only when the target choice finishes the construction,
/// exactly as on the prompted path. The outcome is asserted per drawn mode
/// (three +1/+1 counters, or a shield counter with 3 life, or the fight
/// killing the Bear) — the row pins the invariant, not one seed's draw. Fails
/// if the random draw recorded the dilemma before the construction finished,
/// or placed the observer above the half-built entry.
#[test]
fn a_random_modal_trigger_with_a_targeted_mode_faces_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let seven = add_seven(&mut scenario, P0, db);
    let bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    // Summon: Magus Sisters {4}{G}.
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let saga = scenario.add_real_card(P0, "Summon: Magus Sisters", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let life = runner.life(P0);
    cast(&mut runner, saga);
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority so the Saga resolves");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "REACH: the drawn mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        sources,
        vec![saga],
        "only the half-built chapter trigger is on the stack"
    );
    assert_eq!(hand_len(&runner, P0), hand - 1, "Seven has not drawn yet");
    assert_eq!(
        dilemmas(&runner, P0),
        0,
        "the draw is latched, not recorded"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choose the Bear for the drawn mode");
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        sources,
        vec![saga, seven],
        "REACH: the chapter trigger, with Seven's dilemma trigger above it"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
    runner.pass_both_players();
    assert_eq!(
        hand_len(&runner, P0),
        hand,
        "REACH: Seven's draw resolved first"
    );
    drive(&mut runner, Plan::default());
    let shield = runner.state().objects[&bear]
        .counters(Reader::Outside)
        .get(&CounterType::Shield)
        .copied()
        .unwrap_or(0);
    if runner.state().objects[&bear].zone == Zone::Graveyard {
        // Fight! was drawn: the 5/5 Saga fought the Bear.
        assert_eq!(
            (runner.life(P0), shield, plus_counters(&runner, bear)),
            (life, 0, 0),
            "the fight killed the Bear and nothing else applied"
        );
    } else if runner.life(P0) == life + 3 {
        // Defense! was drawn.
        assert_eq!(
            (shield, plus_counters(&runner, bear)),
            (1, 0),
            "the shield counter landed and nothing else applied"
        );
    } else {
        // Combine Powers! was drawn.
        assert_eq!(
            (plus_counters(&runner, bear), shield, runner.life(P0)),
            (3, 0, life),
            "three +1/+1 counters landed and nothing else applied"
        );
    }
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1 + 1,
        "Seven drew exactly once"
    );
    assert!(
        runner.state().stack.is_empty(),
        "REACH: the chapter resolved to an empty stack"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R23 — CR 603.12 + CR 700.2a: Slight Malfunction ("Choose one —
/// • Destroy target artifact. • Roll a six-sided die. When you do, Slight
/// Malfunction deals 1 damage to each of up to X target creatures, where X is
/// the result.") faces exactly one dilemma, when its mode is chosen at cast.
/// The reflexive "When you do" trigger is created during resolution from the
/// spell's context, which no longer carries the chooser latch, so it chooses no
/// modes and Seven of Nine does not draw a second time. Fails if the spell's
/// placement leaves the latch on the chain and the reflexive trigger faces a
/// second dilemma (Seven draws twice and the history holds two).
#[test]
fn a_modal_spell_with_a_reflexive_trigger_faces_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);
    let bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let malfunction = scenario.add_real_card(P0, "Slight Malfunction", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    cast(&mut runner, malfunction);
    let record = drive(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            targets: vec![TargetRef::Object(bear)],
            stop_choosing_targets: true,
            ..Plan::default()
        },
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0],
        "REACH: the spell's mode prompt was answered once, by its controller"
    );
    assert_eq!(
        runner.state().objects[&bear].damage_marked(Reader::Outside),
        1,
        "REACH: the reflexive trigger resolved and dealt its 1 damage"
    );
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1 + 1,
        "Seven drew exactly once: the spell left the hand, one dilemma drew a card"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R24 — CR 601.2b + CR 107.3: Heliod's Intervention ("{X}{W}{W}
/// Instant. Choose one — • Destroy X target artifacts and/or enchantments. •
/// Target player gains twice X life.") announces X before its targets, so the
/// chosen mode's targeting is deferred past the X announcement. The spell still
/// faces exactly one dilemma, recorded once it is on the stack, and Seven of
/// Nine draws once. Fails if the X-deferred route never records the dilemma.
#[test]
fn an_x_deferred_modal_spell_faces_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    // {X}{W}{W} with X = 1.
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let sol_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    let intervention = scenario.add_real_card(P0, "Heliod's Intervention", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    cast(&mut runner, intervention);
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("choose the destroy mode");
    let mut chose_x = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                runner
                    .act(GameAction::ChooseX { value: 1 })
                    .expect("announce X = 1");
                chose_x = true;
            }
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(sol_ring)),
                    })
                    .expect("choose the artifact");
            }
            _ => break,
        }
    }
    assert!(chose_x, "REACH: the spell asked for X");
    drive(&mut runner, Plan::default());
    assert_eq!(
        runner.state().objects[&sol_ring].zone,
        Zone::Graveyard,
        "REACH: the X-deferred mode resolved"
    );
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1 + 1,
        "Seven drew exactly once"
    );
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// R25 — CR 603.3c + CR 115.6: Summon: Magus Sisters with no other
/// creature on the battlefield. "Fights up to one target creature an opponent
/// controls" is a min-0 declaration, so with no legal opposing creature the
/// mode is still eligible for the random draw and is placed with no target and
/// no prompt (the printed ruling: the third mode "doesn't require a target" and
/// "is always eligible to be chosen"). The two counter modes have the Saga
/// itself as their only legal target, auto-selected. Whichever mode the seeded
/// draw picks, no mode prompts for a target and the construction finishes
/// inside the dispatch window; the chapter faces exactly one dilemma, read from
/// the per-turn history (no observer is needed, and every creature observer
/// would be a second legal target). This row scans seeds for one that draws
/// Fight! and pins its empty placement. Fails if the draw marks Fight!
/// unavailable (never observed), prompts for its empty slot, or records no or
/// two dilemmas.
#[test]
fn a_random_modal_trigger_without_a_target_prompt_faces_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut observed_fight = false;
    for seed in 0..=128u64 {
        let mut scenario = GameScenario::new_n_player(2, seed);
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1] {
            for index in 0..5 {
                scenario.add_spell_to_library_top(
                    player,
                    &format!("Library {}-{index}", player.0),
                    false,
                );
            }
        }
        // Summon: Magus Sisters {4}{G}.
        for _ in 0..5 {
            scenario.add_basic_land(P0, ManaColor::Green);
        }
        let saga = scenario.add_real_card(P0, "Summon: Magus Sisters", Zone::Hand, db);
        let mut runner = scenario.build();
        cast(&mut runner, saga);
        for _ in 0..16 {
            // The chapter I trigger is a triggered ability of the Saga: stop the
            // moment it sits on the stack, before it can resolve.
            if runner.state().stack.iter().any(|entry| {
                entry.source_id == saga
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
            }) {
                break;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority so the Saga resolves");
        }
        let chapter = runner
            .state()
            .stack
            .iter()
            .find(|entry| {
                entry.source_id == saga
                    && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
            })
            .unwrap_or_else(|| panic!("seed {seed}: REACH: the chapter is on the stack"));
        let StackEntryKind::TriggeredAbility { ability, .. } = &chapter.kind else {
            unreachable!("the chapter was found as a triggered ability above");
        };
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ),
            "seed {seed}: the drawn mode needed no target prompt: {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            dilemmas(&runner, P0),
            1,
            "seed {seed}: the chapter faced its dilemma when it was placed, not when it resolved"
        );
        if matches!(&ability.effect, Effect::Fight { .. }) {
            observed_fight = true;
            assert!(
                ability.targets.is_empty(),
                "seed {seed}: the no-creature Fight! draw announces no target: {:?}",
                ability.targets
            );
        }
    }
    assert!(
        observed_fight,
        "REACH: some seed draws the printed Fight! mode with no legal target"
    );
}

/// R25b — CR 700.2b + CR 603.3c + CR 115.6 + CR 115.1: Summon: Magus Sisters
/// draws the printed Fight! mode while P1 owns exactly ONE creature. "Fights up
/// to one target creature an opponent controls" is a min-0 declaration, so with
/// one legal target the zero-or-one choice is the controller's: the mode must
/// PROMPT (a lone legal target is not auto-chosen, unlike a mandatory slot) and
/// `ChooseTarget { target: None }` must be accepted. The chapter faces exactly
/// one dilemma when the target step finishes and the trigger is placed with no
/// target. Fails if the slot is not optional (decline refused), if the prompt
/// is missing, or if the dilemma is not recorded exactly once.
#[test]
fn a_random_modal_fight_with_one_legal_target_prompts_and_allows_none() {
    let Some(db) = shared_card_db() else { return };
    let mut reach = None;
    for seed in 0..=128u64 {
        let mut scenario = GameScenario::new_n_player(2, seed);
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1] {
            for index in 0..5 {
                scenario.add_spell_to_library_top(
                    player,
                    &format!("Library {}-{index}", player.0),
                    false,
                );
            }
        }
        // Summon: Magus Sisters {4}{G}.
        for _ in 0..5 {
            scenario.add_basic_land(P0, ManaColor::Green);
        }
        let victim = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
        let saga = scenario.add_real_card(P0, "Summon: Magus Sisters", Zone::Hand, db);
        let mut runner = scenario.build();
        cast(&mut runner, saga);
        for _ in 0..16 {
            match runner.state().waiting_for.clone() {
                WaitingFor::TriggerTargetSelection { .. } => {
                    let is_fight = runner
                        .state()
                        .pending_trigger
                        .as_ref()
                        .is_some_and(|trigger| {
                            matches!(&trigger.ability.effect, Effect::Fight { .. })
                        });
                    if is_fight {
                        reach = Some((runner, saga, victim));
                    }
                    break;
                }
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority so the Saga resolves");
                }
                _ => break,
            }
        }
        if reach.is_some() {
            break;
        }
    }
    let (mut runner, saga, victim) = reach.expect(
        "REACH: some seed draws the printed Fight! mode for chapter I with one legal target",
    );
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "REACH: the Fight! draw prompts for its target: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(target_slots.len(), 1, "one 'up to one' declaration");
    assert_eq!(
        selection.current_slot, 0,
        "the lone legal target is offered, never auto-chosen"
    );
    assert!(target_slots[0].optional, "the min-0 slot permits zero");
    assert_eq!(
        target_slots[0].legal_targets,
        vec![TargetRef::Object(victim)],
        "the lone opposing creature is the only legal target"
    );
    assert_eq!(
        dilemmas(&runner, P0),
        0,
        "the dilemma is recorded when the construction finishes"
    );
    runner
        .act(GameAction::ChooseTarget { target: None })
        .expect("declining an 'up to one' fight is legal");
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "the placed chapter faced exactly one dilemma"
    );
    let placed = runner
        .state()
        .stack
        .iter()
        .rev()
        .find(|entry| entry.source_id == saga)
        .expect("REACH: the Fight! trigger is on the stack");
    let StackEntryKind::TriggeredAbility { ability, .. } = &placed.kind else {
        unreachable!("the chapter is a triggered ability");
    };
    assert!(
        ability.targets.is_empty(),
        "the declined fight announces no target: {:?}",
        ability.targets
    );
}

/// Build a three-player board with Summon: Magus Sisters on the battlefield and
/// TWO creatures owned by P1 (the conceding player), then fire chapter I in a
/// game seeded with `seed`. The two candidates make the min-0 fight declaration
/// offer both at its target prompt, so the departure test can assert the
/// prompt's legal-target set. Returns the runner only when the seeded random
/// mode is the printed Fight! mode and its target prompt is open.
fn sisters_fight_prompt(
    db: &CardDatabase,
    seed: u64,
) -> Option<(GameRunner, ObjectId, Vec<ObjectId>)> {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, seed);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, p2] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let saga = scenario.add_real_card(P0, "Summon: Magus Sisters", Zone::Battlefield, db);
    let victim = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let second_victim = scenario.add_creature(P1, "P1 Wolf", 2, 2).id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    runner.advance_to_phase(Phase::PreCombatMain);
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                let is_fight = runner
                    .state()
                    .pending_trigger
                    .as_ref()
                    .is_some_and(|trigger| matches!(&trigger.ability.effect, Effect::Fight { .. }));
                return is_fight.then_some((runner, saga, vec![victim, second_victim]));
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).ok()?;
            }
            _ => return None,
        }
    }
    None
}

/// F4b — CR 603.3d + CR 115.6 + CR 800.4a: Summon: Magus Sisters' chapter I
/// "Fight! — This creature fights up to one target creature an opponent
/// controls" draws the fight mode while P1 owns the only two opposing
/// creatures. Two candidates keep the announcement interactive (the optional
/// fight still prompts with one legal target). P1 concedes at the target prompt,
/// so zero legal targets remain; an "up to one" declaration with none left
/// announces no target and the ability still goes on the stack (CR 115.6),
/// rather than being removed as unanswerable. Fails if the departure is
/// treated as "no legal target combination" and the trigger is dropped.
#[test]
fn a_departure_leaving_an_up_to_one_fight_with_no_target_completes_the_trigger() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let found = (0..=128).find_map(|seed| sisters_fight_prompt(db, seed));
    let (mut runner, saga, victims) = found.expect(
        "REACH: some seed draws the printed Fight! mode for chapter I and opens its target prompt",
    );
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(target_slots.len(), 1, "one 'up to one' declaration");
            for victim in &victims {
                assert!(
                    target_slots[0]
                        .legal_targets
                        .contains(&TargetRef::Object(*victim)),
                    "each opposing creature is the fight's target: {:?}",
                    target_slots[0].legal_targets
                );
            }
            assert_eq!(
                target_slots[0].legal_targets.len(),
                2,
                "two candidates keep the announcement interactive: {:?}",
                target_slots[0].legal_targets
            );
        }
        other => panic!("REACH: the fight mode asks for its target, got {other:?}"),
    }
    let saga_entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| {
            entry.source_id == saga && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .map(|entry| entry.id)
        .expect("the mid-construction chapter trigger is on the stack");

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the fight target prompt is open");
    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);
    assert!(!runner.state().players[p2.0 as usize].is_eliminated);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "two players remain, so the game continues"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == saga_entry),
        "CR 115.6: the 'up to one' fight with no legal target stays on the stack"
    );
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == saga_entry)
        .expect("found above");
    let ability = entry.ability().expect("the trigger carries its ability");
    assert!(
        ability.targets.is_empty(),
        "no opponent creature remains, so the fight announces no target: {:?}",
        ability.targets
    );
    assert!(
        runner.state().pending_trigger.is_none(),
        "the completed construction releases its cursor"
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "the dilemma faced at the random mode choice is recorded once at placement"
    );

    drive(&mut runner, Plan::default());
    assert!(
        runner.state().stack.is_empty(),
        "the no-target fight resolves and the stack empties"
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "resolution does not record a second dilemma"
    );
}

/// R26 — CR 603.3b + CR 700.2a: "An ability that triggers whenever a player
/// faces a dilemma will resolve before the spell or ability that caused it to
/// trigger." A modal spell (Abzan Charm) and a modal activation (Cankerbloom)
/// each leave Elim Garak, Simple Tailor's trigger above them on the stack.
/// Fails if the observer is placed below its cause.
#[test]
fn a_dilemma_observer_sits_above_the_spell_and_the_activation_that_caused_it() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let garak = scenario.add_real_card(P0, "Elim Garak, Simple Tailor", Zone::Battlefield, db);
    let cankerbloom = scenario.add_real_card(P0, "Cankerbloom", Zone::Battlefield, db);
    let sol_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let sources = |runner: &GameRunner| -> Vec<ObjectId> {
        runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .collect()
    };
    cast(&mut runner, charm);
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the draw mode");
    assert_eq!(
        sources(&runner),
        vec![charm, garak],
        "REACH: the spell with Garak's trigger above it"
    );
    drive(&mut runner, Plan::default());
    runner
        .act(GameAction::ActivateAbility {
            source_id: cankerbloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Cankerbloom");
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("choose the destroy mode");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(sol_ring)),
            })
            .expect("choose the artifact");
    }
    assert_eq!(
        sources(&runner),
        vec![cankerbloom, garak],
        "REACH: the activation with Garak's trigger above it"
    );
    assert_eq!(dilemmas(&runner, P0), 2);
}

// ---------------------------------------------------------------------------
// Narration (the "<player> faces a dilemma" log line). The line is published
// once per completed mode choice, at stack placement (CR 601.2i / CR 602.2b /
// CR 603.3b + CR 734.1), through the log-only `GameEvent::FaceDilemmaPlaced`;
// the choice-time `PlayerPerformedAction { FaceDilemma }` that drives triggers
// is not narrated. Each row reads `ActionResult::log_entries` of every action
// it submits through `GameRunner::act`. Reverting the placement-time event
// (narrating the choice-time event instead) flips the cancel rows to 1 and the
// recast to 2. A modal trigger placed through the `OrderTriggers` resume is
// narrated like any other placement; rows that drain through
// `drain_order_triggers_with_identity` discard the `ActionResult` and so read
// no log entries.
// ---------------------------------------------------------------------------

/// N1 — CR 601.2b + CR 700.2a: a completed modal cast narrates one line, for
/// the caster only.
#[test]
fn a_modal_cast_narrates_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, charm);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ModeChoice { .. }),
        "REACH: the mode prompt is open: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        log.faces_a_dilemma(P0),
        0,
        "nothing is narrated before the choice completes"
    );
    drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(dilemmas(&runner, P0), 1, "REACH: the dilemma was faced");
    assert_eq!(log.faces_a_dilemma(P0), 1);
    assert_eq!(log.faces_a_dilemma(P1), 0);
}

/// N2 — CR 700.2a + CR 700.2d: two modes chosen are one dilemma and one line.
#[test]
fn two_modes_narrate_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    // Atarka's Command {R}{G}.
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Green);
    let command = scenario.add_real_card(P0, "Atarka's Command", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, command);
    drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![1, 3]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(dilemmas(&runner, P0), 1, "REACH: one dilemma was faced");
    assert_eq!(log.faces_a_dilemma(P0), 1);
}

/// N3 — CR 734.1 + ruling 2026-10-07 ("As long as you choose one or more modes
/// for a spell or ability, you've faced a dilemma"): a cast cancelled at its
/// target prompt narrates nothing, and the recast narrates exactly one line for
/// the one completed choice. Fails on the choice-time event: 1 at the prompt,
/// 1 after the cancel, 2 after the recast.
#[test]
fn a_cancelled_cast_narrates_nothing_and_the_recast_narrates_one() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    // Two legal exile targets, so the target prompt is raised.
    scenario.add_creature(P1, "P1 Giant", 4, 4);
    scenario.add_creature(P1, "P1 Second Giant", 4, 4);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, charm);
    log.act(&mut runner, GameAction::SelectModes { indices: vec![0] })
        .expect("choose the exile mode");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "REACH: the exile mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(log.faces_a_dilemma(P0), 0, "at the target prompt");
    log.act(&mut runner, GameAction::CancelCast)
        .expect("cancel the cast");
    assert_eq!(runner.state().objects[&charm].zone, Zone::Hand);
    assert_eq!(log.faces_a_dilemma(P0), 0, "after the cancel");

    log.cast(&mut runner, charm);
    drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "REACH: the recast faced its dilemma"
    );
    assert_eq!(
        log.faces_a_dilemma(P0),
        1,
        "one line for one completed choice"
    );
}

/// N4 — CR 602.2b + CR 734.1: an activation cancelled at its target prompt
/// narrates nothing; the reactivation narrates one line.
#[test]
fn a_cancelled_activation_narrates_nothing_and_the_reactivation_narrates_one() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    add_seven(&mut scenario, P0, db);
    let cankerbloom = scenario.add_real_card(P0, "Cankerbloom", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    let activate = GameAction::ActivateAbility {
        source_id: cankerbloom,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    log.act(&mut runner, activate.clone())
        .expect("activate Cankerbloom");
    log.act(&mut runner, GameAction::SelectModes { indices: vec![0] })
        .expect("choose the destroy-artifact mode");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "REACH: the destroy-artifact mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(log.faces_a_dilemma(P0), 0, "at the target prompt");
    log.act(&mut runner, GameAction::CancelCast)
        .expect("cancel the activation");
    assert_eq!(log.faces_a_dilemma(P0), 0, "after the cancel");

    log.act(&mut runner, activate).expect("reactivate");
    drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![2]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "REACH: the reactivation faced its dilemma"
    );
    assert_eq!(log.faces_a_dilemma(P0), 1);
}

/// N5 — CR 602.2b: a targeted modal activation narrates one line.
#[test]
fn a_targeted_modal_activation_narrates_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    // Two legal artifacts (Seven of Nine and Sol Ring) so the target prompt is raised.
    add_seven(&mut scenario, P0, db);
    let cankerbloom = scenario.add_real_card(P0, "Cankerbloom", Zone::Battlefield, db);
    let sol_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: cankerbloom,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("activate Cankerbloom");
    drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![0]],
            targets: vec![TargetRef::Object(sol_ring)],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(
        runner.state().objects[&sol_ring].zone,
        Zone::Graveyard,
        "REACH: the targeted mode resolved"
    );
    assert_eq!(log.faces_a_dilemma(P0), 1);
}

/// N6 — CR 603.3c + CR 700.2b: a modal trigger with no target prompt (Charming
/// Prince's life mode) narrates one line.
#[test]
fn a_modal_trigger_without_a_target_narrates_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, prince);
    let record = drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0],
        "REACH: the trigger asked for its modes"
    );
    assert_eq!(log.faces_a_dilemma(P0), 1);
}

/// N7 — CR 603.3c: a modal trigger whose chosen mode still needs a target
/// narrates nothing while it waits for the target, and one line once the
/// construction finishes.
#[test]
fn a_target_needing_modal_trigger_narrates_when_it_is_placed() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    let bear = scenario.add_creature(P0, "Owned Bear A", 2, 2).id();
    scenario.add_creature(P0, "Owned Bear B", 2, 2);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, prince);
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { .. }
        ) {
            break;
        }
        log.act(&mut runner, GameAction::PassPriority)
            .expect("pass priority so the Prince resolves");
    }
    log.act(&mut runner, GameAction::SelectModes { indices: vec![2] })
        .expect("choose the exile mode");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "REACH: the exile mode asks for its target: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(log.faces_a_dilemma(P0), 0, "while waiting for the target");
    log.act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        },
    )
    .expect("choose the first Bear");
    assert_eq!(
        log.faces_a_dilemma(P0),
        1,
        "once the trigger is on the stack"
    );
}

/// N8 — CR 700.2b + CR 603.3c: a random-mode trigger (Summon: Magus Sisters,
/// chapter I with no creature to fight) narrates one line, at placement.
#[test]
fn a_random_modal_trigger_narrates_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let saga = scenario.add_real_card(P0, "Summon: Magus Sisters", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, saga);
    for _ in 0..8 {
        if runner.state().stack.iter().any(|entry| {
            entry.source_id == saga && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }) {
            break;
        }
        log.act(&mut runner, GameAction::PassPriority)
            .expect("pass priority so the Saga resolves");
    }
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "REACH: the chapter faced its dilemma"
    );
    assert_eq!(log.faces_a_dilemma(P0), 1);
    while !runner.state().stack.is_empty() {
        log.act(&mut runner, GameAction::PassPriority)
            .expect("pass priority so the chapter resolves");
    }
    assert_eq!(log.faces_a_dilemma(P0), 1, "resolving adds no second line");
}

/// N9 — CR 601.2b + CR 107.3: an X-deferred modal spell narrates nothing at the
/// X prompt (the entry is not placed yet) and one line at the end.
#[test]
fn an_x_deferred_modal_spell_narrates_when_it_is_placed() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let sol_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    let intervention = scenario.add_real_card(P0, "Heliod's Intervention", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, intervention);
    log.act(&mut runner, GameAction::SelectModes { indices: vec![0] })
        .expect("choose the destroy mode");
    let mut chose_x = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                assert_eq!(log.faces_a_dilemma(P0), 0, "at the X prompt");
                log.act(&mut runner, GameAction::ChooseX { value: 1 })
                    .expect("announce X = 1");
                chose_x = true;
            }
            WaitingFor::TargetSelection { .. } => {
                log.act(
                    &mut runner,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(sol_ring)),
                    },
                )
                .expect("choose the artifact");
            }
            _ => break,
        }
    }
    assert!(chose_x, "REACH: the spell asked for X");
    drive_logged(&mut runner, Plan::default(), &mut log);
    assert_eq!(dilemmas(&runner, P0), 1, "REACH: the dilemma was faced");
    assert_eq!(log.faces_a_dilemma(P0), 1);
}

/// N10 — CR 700.2b + CR 603.3c: Panharmonicon doubles Charming Prince's trigger
/// into two triggered abilities; each faces its own dilemma and is narrated.
#[test]
fn two_triggers_in_one_batch_narrate_two_dilemmas() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    scenario.add_real_card(P0, "Panharmonicon", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let prince = scenario.add_real_card(P0, "Charming Prince", Zone::Hand, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, prince);
    let record = drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![1], vec![1]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0, P0],
        "REACH: both triggers asked"
    );
    assert_eq!(dilemmas(&runner, P0), 2);
    assert_eq!(log.faces_a_dilemma(P0), 2);
}

/// N11 — CR 700.2e: "An opponent chooses one": the line names the player who
/// chose the mode, not the caster.
#[test]
fn the_narrated_dilemma_names_the_mode_chooser() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    // Library of Lat-Nam {4}{U}: four generic plus one blue pip.
    for color in [
        ManaColor::Blue,
        ManaColor::White,
        ManaColor::Black,
        ManaColor::Red,
        ManaColor::Green,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let library = scenario.add_real_card(P0, "Library of Lat-Nam", Zone::Hand, db);
    let mut runner = scenario.build();
    let hand = hand_len(&runner, P0);
    let (p0, p1) = (runner.life(P0), runner.life(P1));
    let mut log = Narration::default();
    log.cast(&mut runner, library);
    let record = drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![0]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(record.mode_choosers, vec![P1], "REACH: the opponent chose");
    assert_eq!(log.faces_a_dilemma(P1), 1);
    assert_eq!(log.faces_a_dilemma(P0), 0);
    assert_eq!(
        hand_len(&runner, P0),
        hand - 1,
        "the cast left the hand; the delayed draw waits for the upkeep"
    );
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (p0, p1),
        "the card itself changes no life"
    );
    assert_one_upkeep_delayed_trigger(&runner, P0);
}

/// N12 — CR 707.10 + CR 700.2g: a stack copy inherits the modes, faces no
/// dilemma, and adds no line.
#[test]
fn a_copy_narrates_no_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Green);
    let command = scenario.add_real_card(P0, "Atarka's Command", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
    let mut runner = scenario.build();
    let p1 = runner.life(P1);
    let mut log = Narration::default();
    log.cast(&mut runner, command);
    log.act(
        &mut runner,
        GameAction::SelectModes {
            indices: vec![1, 3],
        },
    )
    .expect("choose the command's modes");
    log.cast(&mut runner, twincast);
    drive_logged(
        &mut runner,
        Plan {
            targets: vec![TargetRef::Object(command)],
            optional: vec![false],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(runner.life(P1), p1 - 6, "REACH: the copy resolved");
    assert_eq!(log.faces_a_dilemma(P0), 1, "the original's one line only");
}

/// N13 — "as you choose one or more modes": choosing zero modes narrates
/// nothing; the same turn's Abzan Charm narrates one line.
#[test]
fn zero_modes_narrate_no_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = board();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let call = scenario.add_real_card(P0, "Call Damage Control", Zone::Hand, db);
    let charm = add_abzan_charm(&mut scenario, db);
    let mut runner = scenario.build();
    let mut log = Narration::default();
    log.cast(&mut runner, call);
    let record = drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(
        record.mode_choosers,
        vec![P0],
        "REACH: the mode prompt was raised"
    );
    assert_eq!(log.faces_a_dilemma(P0), 0);

    log.cast(&mut runner, charm);
    drive_logged(
        &mut runner,
        Plan {
            modes: vec![vec![1]],
            ..Plan::default()
        },
        &mut log,
    );
    assert_eq!(log.faces_a_dilemma(P0), 1);
}

// ---------------------------------------------------------------------------
// A caster who departs mid-announcement still owes the surviving mode
// chooser's dilemma in the history (CR 104.3a + CR 800.4a + CR 603.2).
// The departure is not an undone action
// (CR 734.1), so the choice the surviving chooser made still occurred.
// ---------------------------------------------------------------------------

/// `add_real_card` stages a pre-existing permanent (not summoning-sick). Mark
/// `id` as having entered this turn (CR 302.6) so a turn walk's
/// declare-attackers step has no candidate and the engine auto-submits the
/// empty declaration (CR 508.1a): the walk reaches the end step without an
/// attack prompt.
fn mark_entered_this_turn(runner: &mut GameRunner, id: ObjectId) {
    let turn = runner.state().turn_number;
    let object = runner.state_mut().objects.get_mut(&id).unwrap();
    object.entered_battlefield_turn = Some(turn);
    object.summoning_sick = true;
}

fn officers(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Battlefield && object.name == "Officer")
        .count()
}

/// P0 (active) controls Seven of Nine and Captain Benjamin Sisko; P1 controls
/// Leyline of Anticipation (so P1 may cast the sorcery on P0's turn), five
/// basic lands and five mana in the pool, and holds Library of Lat-Nam. P1
/// holds priority with an empty stack when the board is returned.
struct DepartingCaster {
    runner: GameRunner,
    library: ObjectId,
}

fn departing_caster(db: &CardDatabase) -> DepartingCaster {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..8 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let seven = add_seven(&mut scenario, P0, db);
    let sisko = scenario.add_real_card(P0, "Captain Benjamin Sisko", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Leyline of Anticipation", Zone::Battlefield, db);
    // Library of Lat-Nam {4}{U}: four generic plus one blue pip.
    for color in [
        ManaColor::Blue,
        ManaColor::White,
        ManaColor::Black,
        ManaColor::Red,
        ManaColor::Green,
    ] {
        scenario.add_basic_land(P1, color);
    }
    let library = scenario.add_real_card(P1, "Library of Lat-Nam", Zone::Hand, db);
    // The manual cast pays from the pool.
    scenario.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    mark_entered_this_turn(&mut runner, seven);
    mark_entered_this_turn(&mut runner, sisko);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "REACH: P1 holds priority with an empty stack: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    DepartingCaster { runner, library }
}

/// P1 casts Library of Lat-Nam; P0, the opponent chooser, is asked for the mode.
fn cast_library_to_the_mode_prompt(
    runner: &mut GameRunner,
    library: ObjectId,
    mode: CastPaymentMode,
) {
    let card_id = runner.state().objects[&library].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: library,
            card_id,
            targets: vec![],
            payment_mode: mode,
        })
        .expect("P1 casts Library of Lat-Nam");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ModeChoice { player: P0, .. }
        ),
        "REACH: the opponent chooses the mode: {:?}",
        runner.state().waiting_for
    );
}

fn concede(runner: &mut GameRunner, player: PlayerId) {
    runner
        .act(GameAction::Concede { player_id: player })
        .expect("the player concedes");
    assert!(runner.state().players[player.0 as usize].is_eliminated);
}

fn only_the_announcement_is_on_the_stack(runner: &GameRunner, library: ObjectId) {
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        sources,
        vec![library],
        "REACH: the stack holds only the announcement"
    );
}

/// Sisko's end-step trigger resolves and creates `expected` Officers.
fn end_step_officers(runner: &mut GameRunner, expected: usize) {
    runner.advance_to_end_step();
    assert_eq!(
        (runner.state().active_player, runner.state().phase),
        (P0, Phase::End),
        "REACH: P0's end step"
    );
    drive(runner, Plan::default());
    assert_eq!(officers(runner), expected);
}

/// F1-1 — P1 announces Library of Lat-Nam, P0 chooses its first mode (a draw
/// at the next upkeep; faces a dilemma), P1 concedes while paying. The spell is
/// gone (CR 800.4a), no delayed trigger is registered, Seven of Nine drew
/// exactly once for the dilemma, and P0's history still holds the dilemma it
/// faced: Sisko reads it at P0's end step.
#[test]
fn a_caster_who_concedes_while_paying_leaves_the_choosers_dilemma_in_the_history() {
    let Some(db) = shared_card_db() else { return };
    let DepartingCaster {
        mut runner,
        library,
        ..
    } = departing_caster(db);
    let hand = hand_len(&runner, P0);
    let caster_life = runner.life(P1);
    let mut log = Narration::default();
    cast_library_to_the_mode_prompt(&mut runner, library, CastPaymentMode::Manual);
    log.act(&mut runner, GameAction::SelectModes { indices: vec![0] })
        .expect("P0 chooses the delayed-draw mode");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the cast is parked at its payment: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        dilemmas(&runner, P0),
        0,
        "the history is written at placement"
    );
    only_the_announcement_is_on_the_stack(&runner, library);

    // The concession goes through the narration capture too, so the zero-narration
    // claim below covers the entries the concession itself publishes.
    let before_concession = log.entries.len();
    log.act(&mut runner, GameAction::Concede { player_id: P1 })
        .expect("the caster concedes");
    assert!(
        runner.state().players[P1.0 as usize].is_eliminated,
        "REACH: the caster is eliminated"
    );
    assert!(
        log.entries.len() > before_concession,
        "REACH: the concession's log entries were captured"
    );
    assert!(!runner.state().players[0].is_eliminated);
    assert!(!runner.state().players[2].is_eliminated);
    assert!(
        runner.state().stack.iter().all(|e| e.source_id != library),
        "CR 800.4a: the abandoned spell is off the stack"
    );
    assert_eq!(
        dilemmas(&runner, P0),
        1,
        "the dilemma P0 faced is not undone"
    );
    assert_eq!(log.faces_a_dilemma(P0), 0, "no placement, no narration");

    drive(&mut runner, Plan::default());
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "the abandoned cast registered no delayed trigger"
    );
    assert_eq!(
        hand_len(&runner, P0),
        hand + 1,
        "Seven drew exactly once for the dilemma; the abandoned mode drew nothing"
    );
    assert_eq!(
        runner.life(P1),
        caster_life,
        "the abandoned card never resolved: the caster's life is unchanged"
    );
    assert_eq!(dilemmas(&runner, P0), 1, "recorded exactly once");
    end_step_officers(&mut runner, 1);
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// F1-2 — guard: the caster concedes before the mode is chosen. No dilemma was
/// faced, so nothing is recorded and Sisko makes nothing.
#[test]
fn a_caster_who_concedes_before_the_mode_is_chosen_records_no_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let DepartingCaster {
        mut runner,
        library,
        ..
    } = departing_caster(db);
    let hand = hand_len(&runner, P0);
    cast_library_to_the_mode_prompt(&mut runner, library, CastPaymentMode::Manual);
    concede(&mut runner, P1);
    drive(&mut runner, Plan::default());
    assert_eq!(dilemmas(&runner, P0), 0);
    assert_eq!(hand_len(&runner, P0), hand, "Seven never drew");
    end_step_officers(&mut runner, 0);
}

/// F1-3 — guard on unchanged behavior: the chooser, not the caster, concedes
/// at the payment prompt. The hook does not fire for a surviving caster, and
/// the cast stays the caster's live announcement.
#[test]
fn a_chooser_who_concedes_at_the_payment_prompt_leaves_the_cast_with_its_caster() {
    let Some(db) = shared_card_db() else { return };
    let DepartingCaster {
        mut runner,
        library,
        ..
    } = departing_caster(db);
    cast_library_to_the_mode_prompt(&mut runner, library, CastPaymentMode::Manual);
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("P0 chooses the delayed-draw mode");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the cast is parked at its payment: {:?}",
        runner.state().waiting_for
    );
    concede(&mut runner, P0);
    assert!(!runner.state().players[1].is_eliminated);
    assert!(
        runner.state().stack.iter().any(|e| e.source_id == library),
        "the caster's announcement survives the chooser's departure"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P1, .. }
        ),
        "REACH: the payment is still the caster's (P1): {:?}",
        runner.state().waiting_for
    );
}

/// F1-4 — double-record guard: the cast completes, THEN the caster concedes
/// while the spell sits on the stack. Placement already recorded the dilemma
/// once and the departure must not record it again.
#[test]
fn a_caster_who_concedes_after_placement_records_the_dilemma_once() {
    let Some(db) = shared_card_db() else { return };
    let DepartingCaster {
        mut runner,
        library,
        ..
    } = departing_caster(db);
    cast_library_to_the_mode_prompt(&mut runner, library, CastPaymentMode::Auto);
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("P0 chooses the delayed-draw mode");
    assert!(
        runner.state().stack.iter().any(|e| e.source_id == library),
        "REACH: the spell is on the stack: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(dilemmas(&runner, P0), 1, "recorded at placement");
    concede(&mut runner, P1);
    assert_eq!(dilemmas(&runner, P0), 1, "the departure adds nothing");
    drive(&mut runner, Plan::default());
    assert_eq!(dilemmas(&runner, P0), 1);
}

/// F1-5 — a bystander (neither caster nor chooser) concedes while the cast is
/// parked at its payment; the cast still completes and records exactly one
/// dilemma.
#[test]
fn a_bystander_conceding_during_the_announcement_still_records_one_dilemma() {
    let Some(db) = shared_card_db() else { return };
    let DepartingCaster {
        mut runner,
        library,
        ..
    } = departing_caster(db);
    cast_library_to_the_mode_prompt(&mut runner, library, CastPaymentMode::Manual);
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("P0 chooses the delayed-draw mode");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "REACH: the cast is parked at its payment: {:?}",
        runner.state().waiting_for
    );
    concede(&mut runner, P2);
    assert_eq!(dilemmas(&runner, P0), 0, "still announcing");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 finishes paying from the pool");
    assert!(
        runner.state().stack.iter().any(|e| e.source_id == library),
        "REACH: the spell was placed: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(dilemmas(&runner, P0), 1);
    drive(&mut runner, Plan::default());
    assert_eq!(dilemmas(&runner, P0), 1);
    assert_one_upkeep_delayed_trigger(&runner, P1);
}

/// CR 117.3b + CR 117.5: P0 is the active player, and P1 casts Kogla and
/// Yidaro at flash speed on P0's turn through Leyline of Anticipation. Kogla's
/// modal enters trigger chooses its fight mode, and P2 — the player controlling
/// every legal target — concedes at the target prompt, so the half-built
/// trigger is dropped. The priority the interrupted construction owed belongs
/// to P0, the active player who would have received it, not to P1, the
/// trigger's controller who was answering the prompt.
#[test]
fn a_dropped_non_active_casters_trigger_returns_priority_to_the_active_player() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "Leyline of Anticipation", Zone::Battlefield, db);
    let kogla = scenario.add_real_card(P1, "Kogla and Yidaro", Zone::Hand, db);
    // {2}{R}{R}{G}{G}: four Mountains cover the red pips and the generic
    // portion; two Forests cover the green pips.
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Red);
    }
    for _ in 0..2 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    // P2 controls the only creatures P1 does not control; P0 controls none.
    let foe_bear = scenario.add_creature(P2, "Foe Bear", 2, 2).id();
    let foe_wolf = scenario.add_creature(P2, "Foe Wolf", 3, 1).id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "REACH: P1 holds priority on P0's turn with an empty stack: {:?}",
        runner.state().waiting_for
    );
    cast(&mut runner, kogla);

    let mut prompted = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority so Kogla resolves");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::AbilityModeChoice { player, .. }
            | WaitingFor::ModeChoice { player, .. } => {
                assert_eq!(player, P1, "the non-active caster chooses its own modes");
                runner
                    .act(GameAction::SelectModes { indices: vec![1] })
                    .expect("choose the fight mode");
            }
            WaitingFor::TriggerTargetSelection {
                target_slots,
                player,
                ..
            } => {
                assert_eq!(player, P1, "the caster answers its own trigger");
                let [slot] = target_slots.as_slice() else {
                    panic!("REACH: the fight mode declares one slot, got {target_slots:?}");
                };
                assert!(
                    slot.legal_targets.contains(&TargetRef::Object(foe_bear))
                        && slot.legal_targets.contains(&TargetRef::Object(foe_wolf)),
                    "REACH: P2's creatures are the legal fight targets: {slot:?}"
                );
                prompted = true;
                break;
            }
            other => panic!("unexpected prompt before Kogla's target: {other:?}"),
        }
    }
    assert!(
        prompted,
        "REACH: Kogla's fight mode asks its controller for a target"
    );

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while the target prompt is open");
    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    for foe in [foe_bear, foe_wolf] {
        assert_ne!(
            runner.state().objects[&foe].zone,
            Zone::Battlefield,
            "CR 800.4a: P2's creatures left the game with its owner"
        );
    }
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "the unanswerable target prompt must not survive: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().pending_trigger.is_none(),
        "the half-built trigger's construction cursor is released"
    );
    assert!(runner.state().pending_trigger_entry.is_none());
    assert!(
        !runner.state().stack.iter().any(|entry| {
            entry.source_id == kogla
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "CR 603.3d: the half-built trigger was removed from the stack"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "CR 117.3b + CR 117.5: priority returns to the active player P0, not \
         the trigger's controller P1: {:?}",
        runner.state().waiting_for
    );
}

/// CR 117.3c + CR 117.5: the durable construction recipient the engine
/// persists across a trigger-construction prompt, read from the authoritative
/// state (the field is crate-private, so it is read through its serialized
/// form, as the restore tests do).
fn construction_recipient(runner: &GameRunner) -> Option<PlayerId> {
    serde_json::to_value(runner.state())
        .expect("the authoritative state serializes")
        .get("pending_trigger_construction_priority_recipient")
        .and_then(serde_json::Value::as_u64)
        .map(|seat| PlayerId(seat as u8))
}

/// `controller`'s printed Bothersome Quasit (fixture `b.jsonl`: "Whenever you
/// cast a noncreature spell, goad target creature an opponent controls") plus an
/// Opt in hand and one blue source, plus two vanilla creatures owned by
/// `victim_owner` — the only creatures any opponent of `controller` controls.
/// Two legal targets (not one) keep the engine from auto-selecting a lone
/// creature, so the goad trigger opens the target prompt these tests observe.
/// P0 is the active player.
fn bothersome_quasit_board(
    db: &CardDatabase,
    controller: PlayerId,
    victim_owner: PlayerId,
) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new_n_player(3, 0x5A17);
    scenario.at_phase(Phase::PreCombatMain);
    let quasit = scenario.add_real_card(controller, "Bothersome Quasit", Zone::Battlefield, db);
    scenario.add_basic_land(controller, ManaColor::Blue);
    let opt = scenario.add_real_card(controller, "Opt", Zone::Hand, db);
    let victims = [
        scenario.add_creature(victim_owner, "Foe Bear", 2, 2).id(),
        scenario.add_creature(victim_owner, "Foe Wolf", 3, 1).id(),
    ];
    (scenario.build(), quasit, opt, victims)
}

/// Reach guard: the cast trigger asks `player` for its goad target, and the set
/// of legal targets is exactly the two creatures `victims` names. Two legal
/// targets prove the prompt is a real choice rather than an auto-selection.
fn assert_quasit_goad_prompt(runner: &GameRunner, player: PlayerId, victims: [ObjectId; 2]) {
    match runner.state().waiting_for.clone() {
        WaitingFor::TriggerTargetSelection {
            player: prompt_player,
            target_slots,
            ..
        } => {
            assert_eq!(
                prompt_player, player,
                "the trigger's controller answers its own target"
            );
            let [slot] = target_slots.as_slice() else {
                panic!("REACH: goad declares one target slot, got {target_slots:?}");
            };
            assert_eq!(
                slot.legal_targets.len(),
                2,
                "REACH: both creatures an opponent controls are legal goad targets: {slot:?}"
            );
            for victim in victims {
                assert!(
                    slot.legal_targets.contains(&TargetRef::Object(victim)),
                    "REACH: {victim:?} is a legal goad target: {slot:?}"
                );
            }
        }
        other => panic!(
            "REACH: Bothersome Quasit's cast trigger asks {player:?} for its target; got {other:?}"
        ),
    }
}

/// F5-T (empty-queue drop path) — CR 117.3c + CR 117.5: P0 is the active
/// player; P1 casts Opt on P0's turn. Bothersome Quasit's cast trigger asks P1
/// for a goad target; P2 controls both legal creatures and concedes at that
/// prompt, so both leave and the half-built trigger is dropped. The priority
/// the interrupted construction owed belongs to P1 — the non-active player who
/// cast — not to the active player P0.
///
/// This board has NO deferred sibling, so the drain after the drop returns at
/// its empty-queue guard: the row covers only the empty-queue route and cannot
/// detect a re-install leak. The sibling routes are
/// `a_dropped_triggers_deferred_sibling_target_prompt_keeps_the_batch_recipient`
/// (target prompt) and
/// `a_dropped_triggers_deferred_sibling_without_a_prompt_installs_no_recipient`
/// (no-prompt tail).
#[test]
fn a_dropped_non_active_casters_cast_trigger_returns_priority_to_the_caster() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, quasit, opt, victims) = bothersome_quasit_board(db, P1, P2);

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "REACH: P1 holds priority on P0's turn: {:?}",
        runner.state().waiting_for
    );
    cast(&mut runner, opt);
    assert_quasit_goad_prompt(&runner, P1, victims);
    assert_eq!(
        construction_recipient(&runner),
        Some(P1),
        "CR 117.3c: the cast's construction batch carries the non-active caster"
    );

    concede(&mut runner, P2);
    for victim in victims {
        assert_ne!(
            runner.state().objects[&victim].zone,
            Zone::Battlefield,
            "CR 800.4a: P2's creature left the game with its owner"
        );
    }
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "the unanswerable goad prompt must not survive: {:?}",
        runner.state().waiting_for
    );
    assert!(
        !runner.state().stack.iter().any(|entry| {
            entry.source_id == quasit
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "CR 603.3d: the half-built trigger is removed from the stack"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "CR 117.3c + CR 117.5: priority returns to the non-active caster P1, \
         not to the active player P0: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        construction_recipient(&runner),
        None,
        "CR 117.3b + CR 117.3c: an empty-queue drop leaves no recipient installed"
    );
}

/// F5-Succ (success path) — CR 117.3c + CR 117.5: same board; P1 answers the
/// goad target so the trigger reaches the stack. Once the batch has finished
/// announcing, priority belongs to P1, the non-active caster. With the fix
/// reverted it settles at P0.
#[test]
fn a_completed_non_active_casters_cast_trigger_returns_priority_to_the_caster() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, quasit, opt, victims) = bothersome_quasit_board(db, P1, P2);

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    cast(&mut runner, opt);
    assert_quasit_goad_prompt(&runner, P1, victims);

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victims[0])),
        })
        .expect("P1 goads one of P2's creatures");
    assert!(
        runner.state().stack.iter().any(|entry| {
            entry.source_id == quasit
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "the answered trigger is on the stack"
    );
    assert_eq!(
        construction_recipient(&runner),
        None,
        "the finished batch consumed the construction recipient"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "CR 117.3c + CR 117.5: the non-active caster keeps the priority its own \
         cast earned, not the active player: {:?}",
        runner.state().waiting_for
    );
}

/// F5-A (active-caster regression) — the active caster keeps its own seat:
/// P0 controls Bothersome Quasit and casts Opt, so the settlement wrapper
/// installs P0 as the construction recipient (the same player the active-player
/// baseline would name), and P2's concession at the goad prompt settles at P0.
#[test]
fn an_active_casters_cast_trigger_returns_priority_to_the_caster() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, quasit, opt, victims) = bothersome_quasit_board(db, P0, P2);

    cast(&mut runner, opt);
    assert_quasit_goad_prompt(&runner, P0, victims);
    assert_eq!(
        construction_recipient(&runner),
        Some(P0),
        "CR 117.3c + CR 603.3b: the recipient is the announcer; an active \
         announcer's seat coincides with the active-player baseline"
    );

    concede(&mut runner, P2);
    assert!(
        !runner.state().stack.iter().any(|entry| {
            entry.source_id == quasit
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "CR 603.3d: the dropped trigger left the stack"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "CR 117.3b: the active player's baseline is unchanged: {:?}",
        runner.state().waiting_for
    );
}

/// F5-NEG (resolution-time cast) — CR 117.3b + CR 603.3: P0 is active; P1 casts
/// Violent Outburst (an instant) and cascades into Frost Walker, a power-4
/// creature, while the cascade trigger resolves. That creature cast during a
/// resolution triggers P1's printed Sarkhan's Unsealing, whose "deals 4 damage
/// to any target" opens a target prompt.
///
/// Regression guard on the pre-action `Priority` anchor: a spell cast during a
/// resolution supplies no priority-window actor, so no ordinary-action carrier
/// is installed for P1. The settled priority after an answered target is the
/// pre-existing `finalize_trigger_target_selection` value (the trigger's
/// controller) and is out of scope here.
#[test]
fn a_resolution_time_cast_does_not_carry_the_casters_priority() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 0x5A19);
    scenario.at_phase(Phase::PreCombatMain);
    let unsealing = scenario.add_real_card(P1, "Sarkhan's Unsealing", Zone::Battlefield, db);
    let outburst = scenario.add_real_card(P1, "Violent Outburst", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P1, ManaColor::Red);
    }
    scenario.add_basic_land(P1, ManaColor::Green);
    let miss = scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let hit = scenario.add_real_card(P1, "Frost Walker", Zone::Library, db);
    let filler = scenario.add_real_card(P1, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].library = vec![miss, hit, filler].into();

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    cast(&mut runner, outburst);

    let mut offered = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CastOffer { .. } => {
                offered = true;
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the cascade offer");
            }
            other => panic!("unexpected prompt before the cascade offer: {other:?}"),
        }
    }
    assert!(offered, "REACH: cascade offers Frost Walker");

    runner
        .act(GameAction::CascadeChoice {
            choice: CastChoice::Cast,
        })
        .expect("cast the cascaded Frost Walker without paying its mana cost");

    let mut prompted = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { player, .. } => {
                assert_eq!(
                    player, P1,
                    "the trigger's controller answers its own target"
                );
                assert_ne!(
                    construction_recipient(&runner),
                    Some(P1),
                    "CR 117.3b: a cast made during a resolution supplies no \
                     priority-window actor"
                );
                prompted = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P0)),
                    })
                    .expect("Sarkhan's Unsealing deals 4 damage to the active player");
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the cast trigger");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt before the cast trigger's target: {other:?}"),
        }
    }
    assert!(
        prompted,
        "REACH: the resolution-time creature cast triggers Sarkhan's Unsealing"
    );
    assert!(
        runner.state().stack.iter().any(|entry| {
            entry.source_id == unsealing
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "the answered trigger is on the stack"
    );
    assert_eq!(
        construction_recipient(&runner),
        None,
        "CR 117.3b: a cast made during a resolution never installs an \
         ordinary-action carrier for P1"
    );
}

/// CR 702.6a + CR 702.18a: attach `equipment` to `host` directly and re-derive
/// layers, so the Equipment's "Equipped creature has …" static applies (same
/// pattern as `blocked_by_at_least_threshold::attach`).
fn attach_equipment(runner: &mut GameRunner, equipment: ObjectId, host: ObjectId) {
    let state = runner.state_mut();
    if let Some(AttachTarget::Object(old)) = state.objects[&equipment].attached_to {
        state
            .objects
            .get_mut(&old)
            .unwrap()
            .attachments
            .retain(|id| *id != equipment);
    }
    state.objects.get_mut(&equipment).unwrap().attached_to = Some(AttachTarget::Object(host));
    let host_obj = state.objects.get_mut(&host).unwrap();
    if !host_obj.attachments.contains(&equipment) {
        host_obj.attachments.push(equipment);
    }
    evaluate_layers(state);
}

/// F5 deferred-sibling board. P0 is the active player. P1 controls Bothersome
/// Quasit ("Whenever you cast a noncreature spell, goad target creature an
/// opponent controls") plus one blue source and an Opt in hand; P2 controls
/// the only two creatures an opponent of P1 could goad; P3 controls
/// `observer_name` (a printed "whenever a player/opponent casts a spell"
/// watcher) wearing Lightning Greaves ("Equipped creature has haste and
/// shroud"). Shroud keeps P3's watcher out of the goad slot, so P2's
/// concession empties that slot and the exactly-two reach guard below proves it.
fn four_player_deferred_sibling_board(
    db: &CardDatabase,
    observer_name: &str,
) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2], ObjectId) {
    let mut scenario = GameScenario::new_n_player(4, 0x5A1B);
    scenario.at_phase(Phase::PreCombatMain);
    let quasit = scenario.add_real_card(P1, "Bothersome Quasit", Zone::Battlefield, db);
    scenario.add_basic_land(P1, ManaColor::Blue);
    let opt = scenario.add_real_card(P1, "Opt", Zone::Hand, db);
    let victims = [
        scenario.add_creature(P2, "Foe Bear", 2, 2).id(),
        scenario.add_creature(P2, "Foe Wolf", 3, 1).id(),
    ];
    let observer = scenario.add_real_card(P3, observer_name, Zone::Battlefield, db);
    let greaves = scenario.add_real_card(P3, "Lightning Greaves", Zone::Battlefield, db);
    let mut runner = scenario.build();
    attach_equipment(&mut runner, greaves, observer);
    assert!(
        runner.state().objects[&observer].has_keyword(&Keyword::Shroud),
        "REACH: Lightning Greaves grants shroud, so {observer_name} is not a legal goad target"
    );
    (runner, quasit, opt, victims, observer)
}

/// F5-F (deferred sibling opens a target prompt) — CR 117.3c + CR 117.5 +
/// CR 603.3b + CR 603.3d + CR 800.4a: P0 is the active player; P1 casts Opt on
/// P0's turn. Bothersome Quasit asks P1 for a goad target while P3's Kaervek
/// the Merciless ("Whenever an opponent casts a spell, Kaervek deals damage
/// equal to that spell's mana value to any target") waits in the deferred
/// queue. P2's concession at the goad prompt takes the only legal goad targets
/// with it, so Quasit's half-built ability is dropped (CR 603.3d) and the
/// drain at the end of `eliminate_players` places Kaervek, which pauses on its
/// own any-target prompt.
///
/// The priority the interrupted batch owes still belongs to P1, the non-active
/// caster (CR 117.3c), and the batch's deferred sibling does not change that
/// (CR 117.5). With the fix reverted the drop clears the carrier, so Kaervek's
/// answer settles at `Priority { P3 }` instead of using the carried recipient.
#[test]
fn a_dropped_triggers_deferred_sibling_target_prompt_keeps_the_batch_recipient() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, quasit, opt, victims, kaervek) =
        four_player_deferred_sibling_board(db, "Kaervek the Merciless");

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "REACH: P1 holds priority on P0's turn: {:?}",
        runner.state().waiting_for
    );
    cast(&mut runner, opt);
    assert_quasit_goad_prompt(&runner, P1, victims);
    assert_eq!(
        construction_recipient(&runner),
        Some(P1),
        "CR 117.3c: the cast's construction batch carries the non-active caster"
    );

    concede(&mut runner, P2);
    for victim in victims {
        assert_ne!(
            runner.state().objects[&victim].zone,
            Zone::Battlefield,
            "CR 800.4a: P2's creature left the game with its owner"
        );
    }
    assert!(
        !runner.state().stack.iter().any(|entry| {
            entry.source_id == quasit
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "CR 603.3d: the unanswerable goad trigger was dropped"
    );

    let (prompt_player, slots) = match runner.state().waiting_for.clone() {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            source_id,
            ..
        } => {
            assert_eq!(
                source_id,
                Some(kaervek),
                "REACH: Kaervek's any-target prompt opens after Quasit's is dropped: {:?}",
                runner.state().waiting_for
            );
            (player, target_slots)
        }
        other => panic!(
            "REACH: Kaervek's any-target prompt opens after Quasit's is dropped; got {other:?}"
        ),
    };
    assert_eq!(
        prompt_player, P3,
        "the trigger's controller answers its own target"
    );
    let [slot] = slots.as_slice() else {
        panic!("REACH: Kaervek's any-target declares one slot, got {slots:?}");
    };
    assert!(
        slot.legal_targets.contains(&TargetRef::Player(P0)),
        "REACH: the active player is a legal any-target choice: {slot:?}"
    );
    assert!(
        !slot.legal_targets.contains(&TargetRef::Object(kaervek)),
        "shroud keeps Kaervek out of its own any-target slot: {slot:?}"
    );
    assert_eq!(
        construction_recipient(&runner),
        Some(P1),
        "CR 117.3c + CR 117.5 + CR 603.3b: the deferred sibling prompt keeps the \
         batch's owed recipient (reverted: None)"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P3 points Kaervek's damage at the active player");
    assert!(
        runner.state().stack.iter().any(|entry| {
            entry.source_id == kaervek
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "the answered trigger is on the stack"
    );
    assert_eq!(
        construction_recipient(&runner),
        None,
        "the finished batch consumed the construction recipient"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "CR 117.3c + CR 117.5: the non-active caster keeps the priority its own \
         cast earned, not Kaervek's controller (reverted: Priority{{P3}}): {:?}",
        runner.state().waiting_for
    );
}

/// F5-NT (deferred sibling that needs no target) — CR 117.3b + CR 117.3c +
/// CR 603.3b + CR 603.3d: the same board with a no-target watcher. Eidolon of
/// the Great Revel's printed text is verbatim "Whenever a player casts a spell
/// with mana value 3 or less, this creature deals 2 damage to that player."
/// Opt has mana value 1, so the trigger is queued behind Quasit's prompt but
/// declares no target. After Quasit is dropped the drain places Eidolon
/// directly on the stack and the drop's `Priority { P1 }` stands. The
/// re-install must not fire here: the tail opened no construction prompt, and a
/// live carrier would leak into the next unrelated action (the
/// `finish_trigger_construction_action` contract).
///
/// This row covers only the no-prompt-tail route; the empty-queue route is the
/// existing three-player `a_dropped_non_active_casters_cast_trigger_returns_priority_to_the_caster` row.
#[test]
fn a_dropped_triggers_deferred_sibling_without_a_prompt_installs_no_recipient() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, quasit, opt, victims, eidolon) =
        four_player_deferred_sibling_board(db, "Eidolon of the Great Revel");

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    cast(&mut runner, opt);
    assert_quasit_goad_prompt(&runner, P1, victims);
    assert_eq!(
        construction_recipient(&runner),
        Some(P1),
        "CR 117.3c: the cast's construction batch carries the non-active caster"
    );
    assert!(
        !runner.state().stack.iter().any(|entry| {
            entry.source_id == eidolon
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "REACH: Eidolon's no-target trigger is still deferred behind Quasit's prompt"
    );

    concede(&mut runner, P2);
    assert!(
        !runner.state().stack.iter().any(|entry| {
            entry.source_id == quasit
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "CR 603.3d: the unanswerable goad trigger was dropped"
    );
    assert!(
        runner.state().stack.iter().any(|entry| {
            entry.source_id == eidolon
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "REACH: the drain placed the deferred no-target sibling after the drop"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "CR 117.3c + CR 117.5: the no-prompt tail leaves the caster's priority in \
         place: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        construction_recipient(&runner),
        None,
        "CR 117.3b + CR 117.3c: a drop whose tail opens no prompt must leave no \
         recipient installed"
    );
}
