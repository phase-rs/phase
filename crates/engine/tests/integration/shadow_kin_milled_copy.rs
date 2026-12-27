//! phase-rs/phase#6903 (Shadow Kin): "You may exile a creature card from among
//! the cards milled this way. If you do, this creature becomes a copy of that
//! card, except it has this ability." The pick covers every player's cards
//! milled by this resolution (CR 701.17c), and the copy reads the exiled card
//! (CR 400.7j). Lazav, Familiar Stranger shares the move-then-copy binding.

use std::collections::HashSet;

use super::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, EffectKind};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);

const SHADOW_KIN: &str = "Flash\nAt the beginning of your upkeep, each player mills three cards. You may exile a creature card from among the cards milled this way. If you do, this creature becomes a copy of that card, except it has this ability.";

const LAZAV: &str = "Whenever you commit a crime, put a +1/+1 counter on Lazav. Then you may exile a card from a graveyard. If a creature card was exiled this way, you may have Lazav become a copy of that card until end of turn. This ability triggers only once each turn. (Targeting opponents, anything they control, and/or cards in their graveyards is a crime.)";

const SHOCK: &str = "Shock deals 2 damage to any target.";

/// Stage `names` in `player`'s library, top card first.
fn library(
    scenario: &mut GameScenario,
    db: &CardDatabase,
    player: PlayerId,
    names: &[&str],
) -> Vec<ObjectId> {
    names
        .iter()
        .map(|name| scenario.add_real_card(player, name, Zone::Library, db))
        .collect()
}

struct Board {
    scenario: GameScenario,
    kin: ObjectId,
    elemental: ObjectId,
    angel: ObjectId,
}

/// Three players. An older Serra Angel card sits in P2's graveyard and an Air
/// Elemental on the battlefield, neither milled by Shadow Kin.
fn board(db: &CardDatabase) -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::Untap);
    let kin = {
        let mut builder = scenario.add_creature(P0, "Shadow Kin", 2, 2);
        builder.from_oracle_text_with_keywords(&["Flash"], SHADOW_KIN);
        builder.id()
    };
    let elemental = scenario.add_real_card(P0, "Air Elemental", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P2, "Serra Angel", Zone::Graveyard, db);
    Board {
        scenario,
        kin,
        elemental,
        angel,
    }
}

fn first_upkeep(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    runner.advance_until_stack_empty();
    runner
}

/// Pass priority, declaring no attackers, until `done`. Phase helpers would
/// begin the current upkeep again and put its trigger on the stack twice.
fn pass_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..200 {
        if done(runner.state()) {
            return;
        }
        if runner.waiting_for_kind() == "DeclareAttackers" {
            runner.declare_attackers(&[]).expect("declare no attackers");
        } else {
            runner.pass_holding_team().expect("pass priority");
        }
    }
    panic!("the turn did not reach the expected step");
}

/// Advance to P0's next upkeep and resolve its trigger.
fn next_upkeep_of_p0(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    pass_until(runner, |state| {
        state.turn_number > turn && state.active_player == P0 && state.phase == Phase::Upkeep
    });
    runner.advance_until_stack_empty();
}

fn assert_exile_prompt(runner: &GameRunner, expected: &[ObjectId]) {
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            min_count,
            up_to,
            effect_kind,
            destination,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*effect_kind, EffectKind::ChangeZone);
            assert_eq!(*destination, Some(Zone::Exile));
            assert_eq!((*count, *min_count, *up_to), (1, 0, true));
            assert_eq!(cards.len(), expected.len(), "{cards:?} vs {expected:?}");
            assert_eq!(
                cards.iter().copied().collect::<HashSet<_>>(),
                expected.iter().copied().collect::<HashSet<_>>()
            );
        }
        other => panic!("expected the milled-card pick, got {other:?}"),
    }
}

fn pick(runner: &mut GameRunner, cards: Vec<ObjectId>) {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("answer the pick");
}

fn assert_complete(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Name, power and toughness of `id`.
fn face(runner: &GameRunner, id: ObjectId) -> (String, Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.name.clone(),
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn named(name: &str, power: i32, toughness: i32) -> (String, Option<i32>, Option<i32>) {
    (name.to_string(), Some(power), Some(toughness))
}

#[test]
fn shadow_kin_parses_without_unimplemented() {
    let parsed = parse_oracle_text(
        SHADOW_KIN,
        "Shadow Kin",
        &["Flash".to_string()],
        &["Creature".to_string()],
        &["Shapeshifter".to_string()],
    );
    assert!(!parsed.triggers.is_empty());
    let debug = format!("{parsed:?}");
    assert!(!debug.contains("Unimplemented"), "{debug}");
}

/// Rows 1, 2 and 7: the pick spans all three players' milled cards only, the
/// copy keeps the ability, and the next resolution offers only its own cards.
#[test]
fn shadow_kin_copies_a_card_any_player_milled_this_resolution() {
    let Some(db) = shared_card_db() else { return };
    let Board {
        mut scenario,
        kin,
        elemental,
        angel,
    } = board(db);
    // Three cards milled, one drawn, three milled on P0's next upkeep.
    let p0 = library(
        &mut scenario,
        db,
        P0,
        &[
            "Grizzly Bears",
            "Forest",
            "Island",
            "Plains",
            "Grizzly Bears",
            "Forest",
            "Island",
        ],
    );
    let p1 = library(
        &mut scenario,
        db,
        P1,
        &[
            "Hill Giant",
            "Forest",
            "Island",
            "Plains",
            "Forest",
            "Island",
            "Plains",
        ],
    );
    let p2 = library(
        &mut scenario,
        db,
        P2,
        &[
            "Centaur Courser",
            "Forest",
            "Island",
            "Plains",
            "Centaur Courser",
            "Forest",
            "Island",
        ],
    );
    let mut runner = first_upkeep(scenario);

    assert_exile_prompt(&runner, &[p0[0], p1[0], p2[0]]);
    assert_eq!(zone_of(&runner, angel), Zone::Graveyard);
    assert_eq!(zone_of(&runner, elemental), Zone::Battlefield);
    pick(&mut runner, vec![p1[0]]);
    assert_complete(&runner);
    assert_eq!(zone_of(&runner, p1[0]), Zone::Exile);
    assert_eq!(zone_of(&runner, p0[0]), Zone::Graveyard);
    assert_eq!(zone_of(&runner, p2[0]), Zone::Graveyard);
    assert_eq!(face(&runner, kin), named("Hill Giant", 3, 3));
    assert_eq!(runner.state().objects[&kin].color, vec![ManaColor::Red]);
    assert_eq!(runner.state().objects[&kin].controller, P0);

    next_upkeep_of_p0(&mut runner);
    assert_exile_prompt(&runner, &[p0[4], p2[4]]);
    pick(&mut runner, vec![p2[4]]);
    assert_complete(&runner);
    assert_eq!(zone_of(&runner, p2[4]), Zone::Exile);
    assert_eq!(face(&runner, kin), named("Centaur Courser", 3, 3));
}

/// Row 3: declining exiles nothing and copies nothing.
#[test]
fn shadow_kin_declined_pick_changes_nothing() {
    let Some(db) = shared_card_db() else { return };
    let Board {
        mut scenario, kin, ..
    } = board(db);
    let p0 = library(
        &mut scenario,
        db,
        P0,
        &["Grizzly Bears", "Forest", "Island"],
    );
    let p1 = library(&mut scenario, db, P1, &["Hill Giant", "Forest", "Island"]);
    library(&mut scenario, db, P2, &["Forest", "Island", "Plains"]);
    let mut runner = first_upkeep(scenario);

    assert_exile_prompt(&runner, &[p0[0], p1[0]]);
    pick(&mut runner, vec![]);
    assert_complete(&runner);
    assert_eq!(zone_of(&runner, p0[0]), Zone::Graveyard);
    assert_eq!(zone_of(&runner, p1[0]), Zone::Graveyard);
    assert_eq!(face(&runner, kin), named("Shadow Kin", 2, 2));
}

/// Row 4: with no creature card milled there is no pick and no copy.
#[test]
fn shadow_kin_without_a_milled_creature_does_not_prompt() {
    let Some(db) = shared_card_db() else { return };
    let Board {
        mut scenario, kin, ..
    } = board(db);
    let lands = ["Forest", "Island", "Plains"];
    let mut milled = library(&mut scenario, db, P0, &lands);
    milled.extend(library(&mut scenario, db, P1, &lands));
    milled.extend(library(&mut scenario, db, P2, &lands));
    let runner = first_upkeep(scenario);

    assert_complete(&runner);
    assert_eq!(milled.len(), 9);
    for id in milled {
        assert_eq!(zone_of(&runner, id), Zone::Graveyard);
    }
    assert_eq!(face(&runner, kin), named("Shadow Kin", 2, 2));
}

/// Row 5: cards milled into exile are still the milled cards (CR 701.17c).
#[test]
fn shadow_kin_picks_a_card_milled_into_exile() {
    let Some(db) = shared_card_db() else { return };
    let Board {
        mut scenario, kin, ..
    } = board(db);
    scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    let p0 = library(
        &mut scenario,
        db,
        P0,
        &["Grizzly Bears", "Forest", "Island"],
    );
    let p1 = library(&mut scenario, db, P1, &["Hill Giant", "Forest", "Island"]);
    library(&mut scenario, db, P2, &["Forest", "Island", "Plains"]);
    let mut runner = first_upkeep(scenario);

    assert_eq!(zone_of(&runner, p0[0]), Zone::Exile);
    assert_exile_prompt(&runner, &[p0[0], p1[0]]);
    pick(&mut runner, vec![p1[0]]);
    assert_complete(&runner);
    assert_eq!(zone_of(&runner, p1[0]), Zone::Exile);
    assert_eq!(face(&runner, kin), named("Hill Giant", 3, 3));
}

/// Row 6: while attached by reconfigure, "that card" is still the exiled card,
/// not the host.
#[test]
fn attached_shadow_kin_copies_the_exiled_card_not_its_host() {
    let Some(db) = shared_card_db() else { return };
    let Board {
        mut scenario,
        kin,
        elemental,
        ..
    } = board(db);
    let p0 = library(
        &mut scenario,
        db,
        P0,
        &[
            "Lizard Blades",
            "Forest",
            "Island",
            "Plains",
            "Grizzly Bears",
            "Forest",
            "Island",
        ],
    );
    let lands = [
        "Forest", "Island", "Plains", "Forest", "Island", "Plains", "Forest",
    ];
    library(&mut scenario, db, P1, &lands);
    library(&mut scenario, db, P2, &lands);
    let mut runner = first_upkeep(scenario);

    assert_exile_prompt(&runner, &[p0[0]]);
    pick(&mut runner, vec![p0[0]]);
    assert_complete(&runner);
    assert_eq!(face(&runner, kin).0, "Lizard Blades");

    pass_until(&mut runner, |state| state.phase == Phase::PreCombatMain);
    for _ in 0..2 {
        runner.state_mut().add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        );
    }
    let attach = runner.state().objects[&kin]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::Attach { .. }))
        .expect("the reconfigure attach ability");
    runner
        .activate(kin, attach)
        .target_object(elemental)
        .resolve();
    assert_complete(&runner);
    assert!(runner.state().objects[&elemental]
        .attachments
        .contains(&kin));

    next_upkeep_of_p0(&mut runner);
    assert_exile_prompt(&runner, &[p0[4]]);
    pick(&mut runner, vec![p0[4]]);
    assert_complete(&runner);
    assert_eq!(face(&runner, kin), named("Grizzly Bears", 2, 2));
}

/// Lazav commits a crime with Grizzly Bears and Plains in graveyards and
/// accepts the exile, halting at the two-card pick.
fn lazav_exile_pick(db: &CardDatabase) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let lazav = scenario
        .add_creature_from_oracle(P0, "Lazav, Familiar Stranger", 1, 4, LAZAV)
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
        .id();
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let plains = scenario.add_real_card(P2, "Plains", Zone::Graveyard, db);
    let mut runner = scenario.build();

    let _ = runner.cast(shock).target_player(P1).commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the exile");
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            up_to,
            ..
        } => {
            assert_eq!((*player, *count, *up_to), (P0, 1, false));
            assert_eq!(cards.len(), 2);
            assert!(cards.contains(&bears) && cards.contains(&plains));
        }
        other => panic!("expected the exile pick, got {other:?}"),
    }
    (runner, lazav, bears, plains)
}

/// Row 13a: the accepted copy reads the exiled creature card until end of turn.
#[test]
fn lazav_copies_the_exiled_creature_card_until_end_of_turn() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, lazav, bears, _) = lazav_exile_pick(db);
    pick(&mut runner, vec![bears]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the copy");
    runner.advance_until_stack_empty();
    assert_complete(&runner);
    assert_eq!(zone_of(&runner, bears), Zone::Exile);
    // The +1/+1 counter applies on top of the copied 2/2.
    assert_eq!(face(&runner, lazav), named("Grizzly Bears", 3, 3));

    for _ in 0..4 {
        runner.advance_to_upkeep();
        if runner.state().active_player == P1 && runner.state().phase == Phase::Upkeep {
            break;
        }
        if runner.waiting_for_kind() == "DeclareAttackers" {
            runner.declare_attackers(&[]).expect("declare no attackers");
        }
    }
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(
        face(&runner, lazav),
        named("Lazav, Familiar Stranger", 2, 5)
    );
}

/// Row 13b: exiling a noncreature card offers no copy.
#[test]
fn lazav_offers_no_copy_of_an_exiled_noncreature_card() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, lazav, _, plains) = lazav_exile_pick(db);
    pick(&mut runner, vec![plains]);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(zone_of(&runner, plains), Zone::Exile);
    runner.advance_until_stack_empty();
    assert_complete(&runner);
    assert_eq!(
        face(&runner, lazav),
        named("Lazav, Familiar Stranger", 2, 5)
    );
}
