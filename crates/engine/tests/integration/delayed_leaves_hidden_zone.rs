//! CR 603.6c + CR 603.10a: a delayed "leaves the battlefield" trigger sees a
//! departure to any zone, a hidden one (hand or library) included
//! (phase-rs/phase#12929).
//!
//! CR 603.6c: "Leaves-the-battlefield abilities trigger when a permanent moves
//! from the battlefield to another zone". CR 603.7b: a delayed triggered ability
//! triggers once, the next time its event occurs, unless it has a stated
//! duration. CR 603.7c: it does not affect an object that is no longer in the
//! zone it is expected to be in.
//!
//! The rows after the departures pin other delayed watchers that the same
//! over-wide claim hid: a delayed "is put into a graveyard" (Duskmantle
//! Guildmage) and "enters" (First Day of Class) watcher.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::{GameAction, LearnOption};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
/// Verbatim Oracle text; the card is not in the integration card fixture.
const TRITON_SHORESTALKER: &str = "This creature can't be blocked.";
/// Verbatim Oracle text; the card is not in the integration card fixture.
const DRAUGR_NECROMANCER: &str = "If a nontoken creature an opponent controls would die, exile that card with an ice counter on it instead.\nYou may cast spells from among cards in exile your opponents own with ice counters on them, and you may spend mana from snow sources as though it were mana of any color to cast those spells.";
const COMMAND: &str = "command zone";
const DESTINATION: &str = "Put into";

// ---------------------------------------------------------------- Harness

fn mana() -> Vec<ManaUnit> {
    [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|color| (0..10).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![])))
    .collect()
}

fn scenario_with(format: FormatConfig, players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(format, players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..players {
        let player = PlayerId(seat);
        for i in 0..6 {
            scenario.add_card_to_library_top(player, &format!("Filler {i}"));
        }
        scenario.with_mana_pool(player, mana());
    }
    scenario
}

fn scenario(players: u8) -> GameScenario {
    scenario_with(FormatConfig::standard(), players)
}

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("integration card fixture must load");
    scenario.add_real_card(player, name, zone, db)
}

/// The answers a row gives to the prompts it expects.
#[derive(Default)]
struct Answers {
    replacement: Option<&'static str>,
    trigger_target: Option<ObjectId>,
    keep_legend: Option<ObjectId>,
    dig: Vec<ObjectId>,
}

/// What a drive saw: its events, the source of every triggered ability that
/// reached the stack, and the prompts it answered.
#[derive(Default)]
struct Run {
    events: Vec<GameEvent>,
    triggered: Vec<(ObjectId, ObjectId)>,
    replacement_prompts: usize,
    legend_prompts: usize,
}

impl Run {
    fn triggers_from(&self, source: ObjectId) -> usize {
        self.triggered
            .iter()
            .filter(|(_, from)| *from == source)
            .count()
    }

    fn moved(&self, object: ObjectId, zone: Zone) -> bool {
        self.events.iter().any(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, to, .. } if *object_id == object && *to == zone
            )
        })
    }
}

/// Answer prompts and pass priority until the stack is empty at a priority
/// window.
fn drive(runner: &mut GameRunner, answers: &Answers, run: &mut Run) {
    for _ in 0..80 {
        for entry in &runner.state().stack {
            if let StackEntryKind::TriggeredAbility { source_id, .. } = &entry.kind {
                if !run.triggered.iter().any(|(id, _)| *id == entry.id) {
                    run.triggered.push((entry.id, *source_id));
                }
            }
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                run.events
                    .extend(runner.pass_holding_team().expect("pass priority"));
                continue;
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::ReplacementChoice { candidates, .. } => {
                run.replacement_prompts += 1;
                let index = match answers.replacement {
                    Some(wanted) => candidates
                        .iter()
                        .position(|c| c.description.contains(wanted))
                        .unwrap_or_else(|| panic!("no {wanted:?} candidate in {candidates:?}")),
                    None => 0,
                };
                GameAction::ChooseReplacement { index }
            }
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(
                    answers.trigger_target.expect("a trigger target"),
                )),
            },
            WaitingFor::ChooseLegend { .. } => {
                run.legend_prompts += 1;
                GameAction::ChooseLegend {
                    keep: answers.keep_legend.expect("a legend to keep"),
                }
            }
            WaitingFor::LearnChoice { .. } => GameAction::LearnDecision {
                choice: LearnOption::Skip,
            },
            WaitingFor::DigChoice { .. } => GameAction::SelectCards {
                cards: answers.dig.clone(),
            },
            WaitingFor::DigBottomOrder { cards, .. } => GameAction::SelectCards { cards },
            other => panic!("unhandled prompt: {other:?}"),
        };
        run.events
            .extend(runner.act(action).expect("answer accepted").events);
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

fn cast_with(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: Option<ObjectId>,
    answers: &Answers,
) -> Run {
    let mut run = Run::default();
    let cast = runner.cast(spell);
    let cast = match target {
        Some(target) => cast.target_object(target),
        None => cast,
    };
    drop(cast.commit());
    drive(runner, answers, &mut run);
    run
}

fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) -> Run {
    cast_with(runner, spell, Some(target), &Answers::default())
}

fn activate_at(runner: &mut GameRunner, source: ObjectId, index: usize, target: ObjectId) {
    runner
        .activate(source, index)
        .target_object(target)
        .resolve();
    drive(runner, &Answers::default(), &mut Run::default());
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn delayed(runner: &GameRunner) -> usize {
    runner.state().delayed_triggers.len()
}

// ---------------------------------------------------------------- Phantasmal Mount

struct Mount {
    runner: GameRunner,
    mount: ObjectId,
    rider: ObjectId,
    other: ObjectId,
    spells: Vec<ObjectId>,
}

/// Phantasmal Mount activated on a 1/1, with `spells` in P0's hand and a second
/// creature nobody watches.
fn mount_board(spells: &[&str]) -> Mount {
    let mut scenario = scenario(2);
    let mount = card(&mut scenario, P0, "Phantasmal Mount", Zone::Battlefield);
    let rider = scenario
        .add_creature_from_oracle(P0, "Triton Shorestalker", 1, 1, TRITON_SHORESTALKER)
        .id();
    let other = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let spells = spells
        .iter()
        .map(|name| card(&mut scenario, P0, name, Zone::Hand))
        .collect();
    let mut runner = scenario.build();
    activate_at(&mut runner, mount, 0, rider);
    assert_eq!(
        delayed(&runner),
        2,
        "reach-guard: both delayed triggers are installed"
    );
    Mount {
        runner,
        mount,
        rider,
        other,
        spells,
    }
}

fn removing_the_ridden_creature_sacrifices_the_mount(spell: &str, destination: Zone) {
    let mut board = mount_board(&[spell]);
    let run = cast_at(&mut board.runner, board.spells[0], board.rider);
    assert!(
        run.moved(board.rider, destination),
        "reach-guard: {spell} moves the creature to {destination:?}"
    );
    assert_eq!(zone(&board.runner, board.mount), Zone::Graveyard, "{spell}");
}

#[test]
fn mount_is_sacrificed_when_the_creature_is_returned_to_hand() {
    removing_the_ridden_creature_sacrifices_the_mount("Unsummon", Zone::Hand);
}

#[test]
fn mount_is_sacrificed_when_the_creature_is_put_into_a_library() {
    removing_the_ridden_creature_sacrifices_the_mount("Time Ebb", Zone::Library);
}

#[test]
fn mount_is_sacrificed_when_the_creature_is_destroyed() {
    removing_the_ridden_creature_sacrifices_the_mount("Murder", Zone::Graveyard);
}

#[test]
fn mount_is_sacrificed_when_the_creature_is_exiled() {
    removing_the_ridden_creature_sacrifices_the_mount("Swords to Plowshares", Zone::Exile);
}

#[test]
fn returning_the_mount_sacrifices_the_creature() {
    let mut board = mount_board(&["Boomerang"]);
    cast_at(&mut board.runner, board.spells[0], board.mount);
    assert_eq!(zone(&board.runner, board.mount), Zone::Hand, "reach-guard");
    assert_eq!(zone(&board.runner, board.rider), Zone::Graveyard);
}

/// CR 603.7c: both watched objects are in a hand when the triggers resolve, so
/// neither payload touches them.
#[test]
fn returning_both_at_once_fires_and_leaves_both_in_hand() {
    let mut board = mount_board(&["Evacuation"]);
    cast_with(
        &mut board.runner,
        board.spells[0],
        None,
        &Answers::default(),
    );
    assert_eq!(zone(&board.runner, board.mount), Zone::Hand, "reach-guard");
    assert_eq!(zone(&board.runner, board.rider), Zone::Hand, "reach-guard");
    assert_eq!(delayed(&board.runner), 0, "both delayed triggers fired");
    assert!(board.runner.state().stack.is_empty());
}

/// N1: another creature leaving is not "that creature" leaving.
#[test]
fn another_creature_leaving_keeps_the_mount() {
    let mut board = mount_board(&["Unsummon", "Unsummon"]);
    cast_at(&mut board.runner, board.spells[0], board.other);
    assert_eq!(zone(&board.runner, board.other), Zone::Hand, "reach-guard");
    assert_eq!(zone(&board.runner, board.mount), Zone::Battlefield);
    assert_eq!(delayed(&board.runner), 2);

    cast_at(&mut board.runner, board.spells[1], board.rider);
    assert_eq!(zone(&board.runner, board.mount), Zone::Graveyard);
}

/// N2, CR 702.26d: phasing out is not leaving the battlefield.
#[test]
fn phasing_the_creature_out_keeps_the_mount() {
    let mut board = mount_board(&["Slip Out the Back"]);
    cast_at(&mut board.runner, board.spells[0], board.rider);
    assert!(
        board.runner.state().objects[&board.rider].is_phased_out(),
        "reach-guard"
    );
    assert_eq!(zone(&board.runner, board.mount), Zone::Battlefield);
    assert_eq!(delayed(&board.runner), 2);
}

/// N4, CR 603.7b: the returned creature is a new object, and the clause already
/// fired on its first departure.
#[test]
fn a_second_departure_does_not_fire_the_clause_again() {
    let mut board = mount_board(&["Cloudshift", "Unsummon"]);
    let mut run = cast_at(&mut board.runner, board.spells[0], board.rider);
    assert_eq!(
        zone(&board.runner, board.mount),
        Zone::Graveyard,
        "reach-guard: the first departure sacrifices the Mount"
    );
    let second = cast_at(&mut board.runner, board.spells[1], board.rider);
    assert!(second.moved(board.rider, Zone::Hand), "reach-guard");
    run.triggered.extend(second.triggered);
    // One per clause: "that creature" left, then the Mount left.
    assert_eq!(run.triggers_from(board.mount), 2);
}

// ---------------------------------------------------------------- Self-watching cards

#[test]
fn returning_animate_dead_sacrifices_the_creature() {
    let mut scenario = scenario(3);
    let bears = card(&mut scenario, P1, "Grizzly Bears", Zone::Graveyard);
    let animate = card(&mut scenario, P0, "Animate Dead", Zone::Hand);
    let boomerang = card(&mut scenario, P2, "Boomerang", Zone::Hand);
    let mut runner = scenario.build();
    cast_at(&mut runner, animate, bears);
    assert_eq!(zone(&runner, bears), Zone::Battlefield, "reach-guard");
    assert_eq!(runner.state().objects[&bears].controller, P0, "reach-guard");

    runner.pass_holding_team().expect("P0 passes");
    runner.pass_holding_team().expect("P1 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "reach-guard: P2 holds priority"
    );
    cast_at(&mut runner, boomerang, animate);

    assert_eq!(zone(&runner, animate), Zone::Hand, "reach-guard");
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert!(runner.state().players[1].graveyard.contains(&bears));
}

#[test]
fn returning_oubliette_phases_the_creature_in_tapped() {
    let mut scenario = scenario(2);
    let bears = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let oubliette = card(&mut scenario, P0, "Oubliette", Zone::Hand);
    let boomerang = card(&mut scenario, P0, "Boomerang", Zone::Hand);
    let mut runner = scenario.build();
    let answers = Answers {
        trigger_target: Some(bears),
        ..Answers::default()
    };
    cast_with(&mut runner, oubliette, None, &answers);
    assert!(
        runner.state().objects[&bears].is_phased_out(),
        "reach-guard"
    );

    cast_at(&mut runner, boomerang, oubliette);

    assert_eq!(zone(&runner, oubliette), Zone::Hand, "reach-guard");
    assert!(!runner.state().objects[&bears].is_phased_out());
    assert!(runner.state().objects[&bears].tapped);
}

struct Barge {
    runner: GameRunner,
    barge: ObjectId,
    bears: ObjectId,
    spells: Vec<ObjectId>,
}

fn barge_board(owner_of_bears: PlayerId, spells: &[&str]) -> Barge {
    let mut scenario = scenario(2);
    let barge = card(&mut scenario, P0, "War Barge", Zone::Battlefield);
    let bears = card(
        &mut scenario,
        owner_of_bears,
        "Grizzly Bears",
        Zone::Battlefield,
    );
    let spells = spells
        .iter()
        .map(|name| card(&mut scenario, P0, name, Zone::Hand))
        .collect();
    let mut runner = scenario.build();
    activate_at(&mut runner, barge, 0, bears);
    assert_eq!(delayed(&runner), 1, "reach-guard");
    Barge {
        runner,
        barge,
        bears,
        spells,
    }
}

#[test]
fn returning_war_barge_destroys_the_creature() {
    let mut board = barge_board(P1, &["Boomerang"]);
    cast_at(&mut board.runner, board.spells[0], board.barge);
    assert_eq!(zone(&board.runner, board.barge), Zone::Hand, "reach-guard");
    assert_eq!(zone(&board.runner, board.bears), Zone::Graveyard);
}

/// N3, CR 603.7c + CR 400.7: a creature that left and returned is a new object,
/// which the Barge's payload does not destroy.
#[test]
fn returning_war_barge_spares_a_flickered_creature() {
    let mut board = barge_board(P0, &["Cloudshift", "Boomerang"]);
    let flicker = cast_at(&mut board.runner, board.spells[0], board.bears);
    assert!(flicker.moved(board.bears, Zone::Exile), "reach-guard");

    cast_at(&mut board.runner, board.spells[1], board.barge);

    assert_eq!(delayed(&board.runner), 0, "the trigger fired");
    assert_eq!(zone(&board.runner, board.bears), Zone::Battlefield);
}

/// N5, CR 514.2: "this turn" ends at the creating turn's cleanup.
#[test]
fn returning_war_barge_on_a_later_turn_destroys_nothing() {
    let mut board = barge_board(P1, &["Boomerang"]);
    let start = board.runner.state().turn_number;
    for _ in 0..200 {
        let state = board.runner.state();
        if state.turn_number > start && state.phase == Phase::PreCombatMain {
            break;
        }
        match state.waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                board
                    .runner
                    .declare_attackers(&[])
                    .expect("declare no attackers");
            }
            WaitingFor::Priority { .. } => {
                board.runner.pass_holding_team().expect("pass priority");
            }
            other => panic!("unexpected prompt while passing turns: {other:?}"),
        }
    }
    board.runner.pass_holding_team().expect("P1 passes");
    assert!(
        matches!(board.runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach-guard: P0 holds priority on P1's turn"
    );
    for unit in mana() {
        board.runner.state_mut().players[0].mana_pool.add(unit);
    }

    cast_at(&mut board.runner, board.spells[0], board.barge);

    assert_eq!(zone(&board.runner, board.barge), Zone::Hand, "reach-guard");
    assert_eq!(zone(&board.runner, board.bears), Zone::Battlefield);
}

// ---------------------------------------------------------------- Token and stolen creature

#[test]
fn returning_ugins_token_gives_the_exiled_card() {
    let mut scenario = scenario(2);
    let ugin = card(&mut scenario, P0, "Ugin, the Ineffable", Zone::Battlefield);
    let unsummon = card(&mut scenario, P0, "Unsummon", Zone::Hand);
    let mut runner = scenario.build();
    runner.activate(ugin, 0).resolve();
    drive(&mut runner, &Answers::default(), &mut Run::default());
    let exiled: Vec<ObjectId> = runner.state().exile.iter().copied().collect();
    let [exiled] = exiled[..] else {
        panic!("reach-guard: +1 exiles one card, got {exiled:?}");
    };
    let spirit = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].is_token)
        .expect("reach-guard: +1 creates the Spirit token");

    let run = cast_at(&mut runner, unsummon, spirit);

    assert!(run.moved(spirit, Zone::Hand), "reach-guard");
    assert_eq!(zone(&runner, exiled), Zone::Hand);
    assert!(runner.state().players[0].hand.contains(&exiled));
}

#[test]
fn returning_merieke_destroys_the_stolen_creature() {
    let mut scenario = scenario(2);
    let merieke = card(&mut scenario, P0, "Merieke Ri Berit", Zone::Battlefield);
    let bears = card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let boomerang = card(&mut scenario, P0, "Boomerang", Zone::Hand);
    let mut runner = scenario.build();
    activate_at(&mut runner, merieke, 0, bears);
    assert_eq!(runner.state().objects[&bears].controller, P0, "reach-guard");

    cast_at(&mut runner, boomerang, merieke);

    assert_eq!(zone(&runner, merieke), Zone::Hand, "reach-guard");
    assert!(runner.state().players[1].graveyard.contains(&bears));
}

// ---------------------------------------------------------------- Graveyard and enters watchers

#[test]
fn duskmantle_guildmage_sees_its_own_mill() {
    let mut scenario = scenario(3);
    let guildmage = card(&mut scenario, P0, "Duskmantle Guildmage", Zone::Battlefield);
    let mut runner = scenario.build();
    let (watch, mill): (Vec<_>, Vec<_>) = (0..runner.state().objects[&guildmage].abilities.len())
        .partition(|&i| {
            matches!(
                *runner.state().objects[&guildmage].abilities[i].effect,
                Effect::CreateDelayedTrigger { .. }
            )
        });
    runner.activate(guildmage, watch[0]).resolve();
    assert_eq!(delayed(&runner), 1, "reach-guard");
    let life: Vec<i32> = runner.state().players.iter().map(|p| p.life).collect();

    runner
        .activate(guildmage, mill[0])
        .target_player(P1)
        .resolve();
    drive(&mut runner, &Answers::default(), &mut Run::default());

    assert_eq!(runner.state().players[1].graveyard.len(), 2, "reach-guard");
    let change: Vec<i32> = runner
        .state()
        .players
        .iter()
        .zip(life)
        .map(|(player, before)| player.life - before)
        .collect();
    assert_eq!(change, [0, -2, 0]);
}

#[test]
fn first_day_of_class_sees_collected_company_entries() {
    // No filler: `add_real_card` appends, and Collected Company looks at the top.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana());
    let bears = [(), ()].map(|()| card(&mut scenario, P0, "Grizzly Bears", Zone::Library));
    for _ in 0..4 {
        card(&mut scenario, P0, "Forest", Zone::Library);
    }
    let first_day = card(&mut scenario, P0, "First Day of Class", Zone::Hand);
    let company = card(&mut scenario, P0, "Collected Company", Zone::Hand);
    let mut runner = scenario.build();
    cast_with(&mut runner, first_day, None, &Answers::default());
    assert_eq!(delayed(&runner), 1, "reach-guard");

    let answers = Answers {
        dig: bears.to_vec(),
        ..Answers::default()
    };
    cast_with(&mut runner, company, None, &answers);

    for id in bears {
        assert_eq!(zone(&runner, id), Zone::Battlefield, "reach-guard");
        assert_eq!(
            runner.state().objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1)
        );
    }
}

// ---------------------------------------------------------------- Commander (CR 903.9b)

/// Phantasmal Mount on the commander Isamaru, which `spell` moves to a hand or
/// library; its owner answers the CR 903.9b question with `answer`.
fn commander_departure(spell: &str, answer: &'static str, proposed: Zone) {
    let mut scenario = scenario_with(FormatConfig::commander(), 2);
    let mount = card(&mut scenario, P0, "Phantasmal Mount", Zone::Battlefield);
    let isamaru = card(
        &mut scenario,
        P0,
        "Isamaru, Hound of Konda",
        Zone::Battlefield,
    );
    let spell = card(&mut scenario, P0, spell, Zone::Hand);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&isamaru)
        .expect("Isamaru exists")
        .is_commander = true;
    activate_at(&mut runner, mount, 0, isamaru);
    assert_eq!(delayed(&runner), 2, "reach-guard");

    let answers = Answers {
        replacement: Some(answer),
        ..Answers::default()
    };
    let run = cast_with(&mut runner, spell, Some(isamaru), &answers);

    assert_eq!(run.replacement_prompts, 1, "reach-guard: CR 903.9b prompt");
    let destination = if answer == COMMAND {
        Zone::Command
    } else {
        proposed
    };
    assert!(run.moved(isamaru, destination), "reach-guard");
    assert_eq!(zone(&runner, mount), Zone::Graveyard);
    // One per clause: "that creature" left, then the Mount left.
    assert_eq!(run.triggers_from(mount), 2);
    assert_eq!(delayed(&runner), 0);
}

#[test]
fn commander_bounced_to_the_command_zone_fires() {
    commander_departure("Unsummon", COMMAND, Zone::Hand);
}

#[test]
fn commander_bounced_to_hand_fires() {
    commander_departure("Unsummon", DESTINATION, Zone::Hand);
}

#[test]
fn commander_warped_to_the_command_zone_fires() {
    commander_departure("Chaos Warp", COMMAND, Zone::Library);
}

#[test]
fn commander_warped_into_the_library_fires() {
    commander_departure("Chaos Warp", DESTINATION, Zone::Library);
}

// ---------------------------------------------------------------- Ordinary trigger and legend rule

/// CR 603.2c: a printed leaves trigger still fires exactly once.
#[test]
fn printed_leaves_trigger_fires_once_on_a_bounce() {
    let mut scenario = scenario(2);
    let thragtusk = card(&mut scenario, P0, "Thragtusk", Zone::Battlefield);
    let unsummon = card(&mut scenario, P0, "Unsummon", Zone::Hand);
    let mut runner = scenario.build();

    cast_at(&mut runner, unsummon, thragtusk);

    assert_eq!(zone(&runner, thragtusk), Zone::Hand, "reach-guard");
    let beasts = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| runner.state().objects[id].is_token)
        .count();
    assert_eq!(beasts, 1);
}

/// CR 603.2c + CR 704.5j: the legend-rule move pauses on two exile replacements
/// (Kalitas, Draugr Necromancer) for the nontoken loser, while the token loser dies.
/// Death Frenzy's recurring watcher fires once for that death, and once for the
/// state-based death that was already waiting behind the legend choice.
#[test]
fn a_paused_legend_move_fires_a_recurring_watcher_once_per_death() {
    let mut scenario = scenario(2);
    card(&mut scenario, P0, "Mirror Gallery", Zone::Battlefield);
    card(&mut scenario, P0, "Glorious Anthem", Zone::Battlefield);
    let yargle = "Yargle, Glutton of Urborg";
    let kept = card(&mut scenario, P0, yargle, Zone::Battlefield);
    let redirected = card(&mut scenario, P0, yargle, Zone::Battlefield);
    let token = scenario.add_creature(P0, yargle, 9, 3).as_legendary().id();
    let soldier = scenario.add_creature(P0, "Soldier", 2, 2).id();
    card(
        &mut scenario,
        P1,
        "Kalitas, Traitor of Ghet",
        Zone::Battlefield,
    );
    scenario.add_creature_from_oracle(P1, "Draugr Necromancer", 4, 4, DRAUGR_NECROMANCER);
    let frenzy = card(&mut scenario, P0, "Death Frenzy", Zone::Hand);
    let command = card(&mut scenario, P0, "Austere Command", Zone::Hand);
    let mut runner = scenario.build();
    for id in [token, soldier] {
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .expect("the token exists")
            .is_token = true;
    }
    cast_with(&mut runner, frenzy, None, &Answers::default());
    assert_eq!(delayed(&runner), 1, "reach-guard");
    assert_eq!(zone(&runner, soldier), Zone::Battlefield, "reach-guard");
    let life = runner.state().players[0].life;

    let answers = Answers {
        keep_legend: Some(kept),
        ..Answers::default()
    };
    let mut run = Run::default();
    drop(runner.cast(command).modes(&[0, 1]).commit());
    drive(&mut runner, &answers, &mut run);

    assert_eq!(run.legend_prompts, 1, "reach-guard");
    assert_eq!(
        run.replacement_prompts, 1,
        "reach-guard: the legend move pauses"
    );
    assert_eq!(zone(&runner, redirected), Zone::Exile, "reach-guard");
    assert!(run.moved(token, Zone::Graveyard), "reach-guard");
    assert!(run.moved(soldier, Zone::Graveyard), "reach-guard");
    assert_eq!(runner.state().players[0].life, life + 2);
}

// ---------------------------------------------------------------- Co-departing suppressor

/// A Good Day to Die on a creature, then Wrath of God; returns the cards P0 drew.
fn draws_when_wrath_kills_the_watched_creature(with_hushbringer: bool) -> usize {
    let mut scenario = scenario(2);
    let bears = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let hushbringer =
        with_hushbringer.then(|| card(&mut scenario, P0, "Hushbringer", Zone::Battlefield));
    let good_day = card(&mut scenario, P0, "A Good Day to Die", Zone::Hand);
    let wrath = card(&mut scenario, P0, "Wrath of God", Zone::Hand);
    let mut runner = scenario.build();
    cast_at(&mut runner, good_day, bears);
    assert_eq!(delayed(&runner), 1, "reach-guard");
    let library = runner.state().players[0].library.len();

    cast_with(&mut runner, wrath, None, &Answers::default());

    assert_eq!(zone(&runner, bears), Zone::Graveyard, "reach-guard");
    if let Some(hushbringer) = hushbringer {
        assert_eq!(zone(&runner, hushbringer), Zone::Graveyard, "reach-guard");
    }
    library - runner.state().players[0].library.len()
}

/// CR 603.10a + CR 603.2g: a Hushbringer that dies with the watched creature
/// still suppresses that death for the delayed trigger.
#[test]
fn a_co_departing_hushbringer_suppresses_the_delayed_death_trigger() {
    assert_eq!(draws_when_wrath_kills_the_watched_creature(false), 1);
    assert_eq!(draws_when_wrath_kills_the_watched_creature(true), 0);
}

// ---------------------------------------------------------------- Mill inside a payment

/// Verbatim Oracle text.
const ANGEL_OF_SUFFERING: &str =
    "Flying\nIf damage would be dealt to you, prevent that damage and mill twice that many cards.";
/// Verbatim Oracle text; the card is not in the integration card fixture.
const UNDERGROUND_RIVER: &str =
    "{T}: Add {C}.\n{T}: Add {U} or {B}. This land deals 1 damage to you.";

/// CR 603.2c: two creature cards milled by one payment's auto-tap are each seen
/// once: twice by Dreadhound, once by Sidisi, Brood Tyrant.
#[test]
fn a_mill_during_automatic_payment_is_observed_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        card(&mut scenario, P0, "Grizzly Bears", Zone::Library);
    }
    scenario.add_creature_from_oracle(P0, "Angel of Suffering", 5, 3, ANGEL_OF_SUFFERING);
    let dreadhound = card(&mut scenario, P0, "Dreadhound", Zone::Battlefield);
    let sidisi = card(&mut scenario, P0, "Sidisi, Brood Tyrant", Zone::Battlefield);
    let river = scenario
        .add_land_from_oracle(P0, "Underground River", UNDERGROUND_RIVER)
        .id();
    let ritual = card(&mut scenario, P0, "Dark Ritual", Zone::Hand);
    let mut runner = scenario.build();

    // Two triggers ask for an order during the cast, which the cast driver
    // does not answer, so the spell is announced directly.
    let card_id = runner.state().objects[&ritual].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: ritual,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .expect("cast Dark Ritual");
    let mut run = Run::default();
    drive(&mut runner, &Answers::default(), &mut run);

    let state = runner.state();
    assert!(state.objects[&river].tapped, "reach-guard: the river paid");
    assert_eq!(state.players[0].library.len(), 2, "reach-guard: two milled");
    assert_eq!(state.players[0].life, 20, "reach-guard: damage prevented");
    assert_eq!(run.triggers_from(dreadhound), 2);
    assert_eq!(state.players[1].life, 18);
    assert_eq!(run.triggers_from(sidisi), 1);
    let zombies = state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == "Zombie")
        .count();
    assert_eq!(zombies, 1);
}
