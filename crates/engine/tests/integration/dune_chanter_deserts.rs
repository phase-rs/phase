//! Dune Chanter: all four printed abilities, driven through the action pipeline,
//! plus Teferi, Mage of Zhalfir's flash grant, which shares the "cards you own
//! that aren't on the battlefield" zone list (issue #10242).
//!
//! CR 611.3a + CR 613.1d: the Desert grant is one continuous effect over lands
//! you control and land cards you own in every other zone. CR 109.5: "you" is the
//! static's current controller, so "control" and "own" can name different players.
//!
//! Dune Chanter, Teferi, Yuma and Ramunap Hydra are built from their full printed
//! text, so these tests read the current parser rather than the card fixture.
//!
//! No row covers the stack or the command zone. A card that is a land and another
//! type can't be cast (CR 305.9), and an Adventure land card has only its
//! Adventure's characteristics on the stack (CR 715.3b).
//! `same_is_true_type_statics.rs` covers those zones of the shared list.

use engine::ai_support::legal_actions_full;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{ActionResult, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::collections::BTreeSet;

use crate::support::shared_card_db;

const DUNE_CHANTER: &str = "Reach\nLands you control and land cards you own that aren't on the battlefield are Deserts in addition to their other types.\nLands you control have \"{T}: Add one mana of any color.\"\n{T}: Mill two cards. You gain 1 life for each land card milled this way.";
const TEFERI: &str = "Flash\nCreature cards you own that aren't on the battlefield have flash.\nEach opponent can cast spells only any time they could cast a sorcery.";
const YUMA: &str = "This spell costs {1} less to cast for each land card in your graveyard.\nWhenever Yuma enters or attacks, you may sacrifice a land. If you do, draw a card.\nWhenever a Desert card is put into your graveyard from anywhere, create a 4/2 green Plant Warrior creature token with reach.";
const RAMUNAP_HYDRA: &str = "Reach, vigilance, trample\nThis creature gets +1/+1 as long as you control a Desert.\nThis creature gets +1/+1 as long as there is a Desert card in your graveyard.";

const FOREST: &[&str] = &["Forest"];
const DESERT_FOREST: &[&str] = &["Forest", "Desert"];

// ---------------------------------------------------------------------------
// Board setup
// ---------------------------------------------------------------------------

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed card fixture must load")
}

fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Builds the board in P0's draw step and passes priority into the main phase.
/// A hand-built board has no applied continuous effects until the first accepted
/// action, so a test whose first own action depends on one starts here.
fn build_and_enter_main_phase(mut scenario: GameScenario) -> GameRunner {
    scenario.at_phase(Phase::Draw);
    let mut runner = scenario.build();
    pass_until_priority_in(&mut runner, P0, Phase::PreCombatMain);
    runner
}

/// Builds the board with `player` as the active player holding priority.
fn build_with_active(scenario: GameScenario, player: PlayerId) -> GameRunner {
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
    runner
}

fn add_dune_chanter(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Dune Chanter", 2, 3)
        .with_subtypes(vec!["Plant", "Druid"])
        .from_oracle_text_with_keywords(&["Mill", "Reach"], DUNE_CHANTER)
        .id()
}

fn add_dune_chanter_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Dune Chanter", 2, 3)
        .with_subtypes(vec!["Plant", "Druid"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        })
        .from_oracle_text_with_keywords(&["Mill", "Reach"], DUNE_CHANTER)
        .id()
}

fn add_teferi(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Teferi, Mage of Zhalfir", 3, 4)
        .with_subtypes(vec!["Human", "Wizard"])
        .as_legendary()
        .from_oracle_text_with_keywords(&["Flash"], TEFERI)
        .id()
}

fn add_yuma(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Yuma, Proud Protector", 6, 6)
        .with_subtypes(vec!["Human", "Ranger"])
        .as_legendary()
        .from_oracle_text(YUMA)
        .id()
}

fn add_ramunap_hydra(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Ramunap Hydra", 3, 3)
        .with_subtypes(vec!["Snake", "Hydra"])
        .from_oracle_text_with_keywords(&["Reach", "Trample", "Vigilance"], RAMUNAP_HYDRA)
        .id()
}

fn add_mana(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaType]) {
    let units = colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(player, units);
}

/// Gives a hand-built game the creature types a real game starts with, which
/// "loses all other ... creature types" reads (CR 205.3m).
fn know_every_creature_type(runner: &mut GameRunner) {
    runner.state_mut().all_creature_types = db().creature_type_vocabulary().to_vec();
}

// ---------------------------------------------------------------------------
// Readers
// ---------------------------------------------------------------------------

#[track_caller]
fn assert_subtypes(runner: &GameRunner, id: ObjectId, expected: &[&str], what: &str) {
    assert_eq!(
        runner.state().objects[&id].card_types.subtypes,
        expected,
        "{what}"
    );
}

#[track_caller]
fn assert_core_types(runner: &GameRunner, id: ObjectId, expected: &[CoreType], what: &str) {
    assert_eq!(
        runner.state().objects[&id].card_types.core_types,
        expected,
        "{what}"
    );
}

#[track_caller]
fn assert_power_toughness(runner: &GameRunner, id: ObjectId, expected: (i32, i32), what: &str) {
    let object = &runner.state().objects[&id];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(expected.0), Some(expected.1)),
        "{what}"
    );
}

#[track_caller]
fn assert_zone(runner: &GameRunner, id: ObjectId, zone: Zone, what: &str) {
    assert_eq!(runner.state().objects[&id].zone, zone, "{what}");
}

fn player(runner: &GameRunner, id: PlayerId) -> &engine::types::player::Player {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == id)
        .expect("the player exists")
}

fn library(runner: &GameRunner, id: PlayerId) -> Vec<ObjectId> {
    player(runner, id).library.iter().copied().collect()
}

/// Controllers of the battlefield tokens named `name`.
fn token_controllers(runner: &GameRunner, name: &str) -> Vec<PlayerId> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.is_token && object.name == name)
        .map(|object| object.controller)
        .collect()
}

fn is_tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

// ---------------------------------------------------------------------------
// Drivers
// ---------------------------------------------------------------------------

#[track_caller]
fn pass(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority must be accepted");
}

/// Passes priority until `done` holds. Panics if another prompt interrupts.
#[track_caller]
fn pass_until(runner: &mut GameRunner, what: &str, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..40 {
        if done(runner) {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "waiting for {what}, got {:?}",
            runner.state().waiting_for
        );
        pass(runner);
    }
    panic!(
        "{what} was not reached; phase {:?}, waiting for {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

#[track_caller]
fn pass_until_priority_in(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    pass_until(runner, "a priority window with an empty stack", |r| {
        r.state().phase == phase
            && r.state().stack.is_empty()
            && matches!(r.state().waiting_for, WaitingFor::Priority { player: p } if p == player)
    });
}

/// Announces `id` from its current zone and expects the refusal `message`.
#[track_caller]
fn assert_cast_not_allowed(runner: &mut GameRunner, id: ObjectId, message: &str) {
    match runner.cast(id).try_resolve() {
        Err(EngineError::ActionNotAllowed(actual)) => assert_eq!(actual, message),
        Err(other) => panic!("expected ActionNotAllowed({message:?}), got {other:?}"),
        Ok(_) => panic!("expected ActionNotAllowed({message:?}), but the cast was accepted"),
    }
}

#[track_caller]
fn assert_invalid_action(result: Result<ActionResult, EngineError>, message: &str) {
    match result {
        Err(EngineError::InvalidAction(actual)) => assert_eq!(actual, message),
        other => panic!("expected InvalidAction({message:?}), got {other:?}"),
    }
}

/// Activates and resolves Dune Chanter's one activated ability, the mill.
#[track_caller]
fn activate_mill(runner: &mut GameRunner, chanter: ObjectId) {
    let index = runner.state().objects[&chanter]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated)
        .expect("Dune Chanter has an activated ability");
    runner.activate(chanter, index).resolve();
}

#[track_caller]
fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("playing the land must be legal");
}

/// Attacks P1 with `yuma` alone and stops at Yuma's "you may sacrifice a land".
#[track_caller]
fn attack_to_yuma_prompt(runner: &mut GameRunner, yuma: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(yuma, AttackTarget::Player(P1))])
        .expect("Yuma must be able to attack");
    pass_until(runner, "Yuma's optional sacrifice", |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        )
    });
}

/// Accepts Yuma's sacrifice, which must offer exactly `land` and `other_land`,
/// gives up `land`, and resolves every trigger.
#[track_caller]
fn sacrifice_to_yuma(runner: &mut GameRunner, land: ObjectId, other_land: ObjectId) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the sacrifice must be legal");
    let WaitingFor::EffectZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the choice of a land to sacrifice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        cards.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([land, other_land]),
        "exactly the lands P0 controls are offered"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .expect("sacrificing the chosen land must be legal");
    runner.advance_until_stack_empty();
}

// ---------------------------------------------------------------------------
// "Lands you control and land cards you own that aren't on the battlefield"
// ---------------------------------------------------------------------------

/// CR 613.1d + CR 205.1b: your lands gain Desert and keep Forest. An opponent's
/// land and your nonland permanent are not affected.
#[test]
fn lands_you_control_are_deserts() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let mine = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let theirs = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db());
    let mut runner = scenario.build();

    pass(&mut runner);

    assert_subtypes(&runner, mine, DESERT_FOREST, "the Forest you control");
    assert_subtypes(&runner, theirs, FOREST, "the opponent's Forest");
    assert_subtypes(&runner, bears, &["Bear"], "your nonland permanent");
}

/// CR 611.3a + CR 400.1: the effect reaches land cards you own in your hand,
/// graveyard, exile and library, but no nonland card and no opponent's card.
#[test]
fn land_cards_you_own_in_every_reachable_zone_are_deserts() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let zones = [Zone::Hand, Zone::Graveyard, Zone::Exile, Zone::Library];
    let forests = zones.map(|zone| (zone, scenario.add_real_card(P0, "Forest", zone, db())));
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    let theirs = scenario.add_real_card(P1, "Forest", Zone::Graveyard, db());
    let mut runner = scenario.build();

    pass(&mut runner);

    for (zone, forest) in forests {
        assert_zone(&runner, forest, zone, "the Forest stays in its zone");
        assert_subtypes(&runner, forest, DESERT_FOREST, &format!("{zone:?}"));
    }
    assert_subtypes(&runner, bears, &["Bear"], "your nonland card");
    assert_subtypes(&runner, theirs, FOREST, "the opponent's land card");
}

/// A land card drawn after the effect began is a Desert card in its new zone.
#[test]
fn a_drawn_land_card_is_still_a_desert() {
    let mut scenario = board();
    scenario.at_phase(Phase::End);
    add_dune_chanter(&mut scenario, P0);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Library, db());
    let mut runner = build_with_active(scenario, P1);
    assert_eq!(library(&runner, P0), vec![forest, island]);

    runner.advance_to_phase(Phase::PreCombatMain);

    assert_eq!(runner.state().active_player, P0);
    assert_zone(&runner, forest, Zone::Hand, "P0 drew the Forest");
    assert_zone(&runner, island, Zone::Library, "P0 drew one card");
    assert_subtypes(&runner, forest, DESERT_FOREST, "the drawn Forest");
}

/// Casts Sand Scout and returns the cards its search offers, with the ids of the
/// Forest and the Desert in the library.
fn sand_scout_search(with_chanter: bool) -> (GameRunner, Vec<ObjectId>, ObjectId, ObjectId) {
    let mut scenario = board();
    if with_chanter {
        add_dune_chanter(&mut scenario, P0);
    }
    let scout = scenario.add_real_card(P0, "Sand Scout", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::White, ManaType::Colorless]);
    // "If an opponent controls more lands than you": two against none.
    scenario.add_real_card(P1, "Forest", Zone::Battlefield, db());
    scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
    let desert = scenario.add_real_card(P0, "Desert", Zone::Library, db());
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let mut runner = scenario.build();

    runner.cast(scout).commit();
    pass_until(&mut runner, "Sand Scout's search", |r| {
        matches!(r.state().waiting_for, WaitingFor::SearchChoice { .. })
    });
    let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for else {
        unreachable!("pass_until stopped at the search");
    };
    let mut offered = cards.clone();
    offered.sort();
    (runner, offered, forest, desert)
}

/// CR 701.23a: a search for "a Desert card" reads the library card's types, so
/// with Dune Chanter a Forest is found. Without it only the printed Desert is.
#[test]
fn a_library_search_for_a_desert_card_finds_a_forest() {
    let (mut runner, offered, forest, desert) = sand_scout_search(true);
    assert_eq!(offered, vec![forest, desert]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("the Forest is a legal find");
    runner.advance_until_stack_empty();
    assert_zone(&runner, forest, Zone::Battlefield, "the found Forest");
    assert!(is_tapped(&runner, forest), "it enters tapped");
    assert_zone(&runner, desert, Zone::Library, "the unchosen Desert");

    let (_, offered, _, desert) = sand_scout_search(false);
    assert_eq!(offered, vec![desert]);
}

/// CR 611.3a: when Dune Chanter leaves, permanents and cards in every zone stop
/// being Deserts.
#[test]
fn lands_stop_being_deserts_when_dune_chanter_dies() {
    let mut scenario = board();
    let chanter = add_dune_chanter(&mut scenario, P0);
    let forests = [
        Zone::Battlefield,
        Zone::Graveyard,
        Zone::Hand,
        Zone::Exile,
        Zone::Library,
    ]
    .map(|zone| (zone, scenario.add_real_card(P0, "Forest", zone, db())));
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
    add_mana(
        &mut scenario,
        P0,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    let mut runner = scenario.build();

    runner.cast(murder).target_object(chanter).commit();
    assert_zone(&runner, murder, Zone::Stack, "Murder waits on the stack");
    for (zone, forest) in forests {
        assert_subtypes(&runner, forest, DESERT_FOREST, &format!("before, {zone:?}"));
    }

    runner.advance_until_stack_empty();
    assert_zone(&runner, chanter, Zone::Graveyard, "Dune Chanter died");
    for (zone, forest) in forests {
        assert_zone(&runner, forest, zone, "the Forest stays in its zone");
        assert_subtypes(&runner, forest, FOREST, &format!("after, {zone:?}"));
    }
}

/// CR 109.5: "you" is the static ability's current controller, for both the
/// lands you control and the land cards you own.
#[test]
fn deserts_follow_dune_chanters_controller() {
    let mut scenario = board();
    let chanter = add_dune_chanter(&mut scenario, P0);
    let mut forests = |player| {
        [Zone::Battlefield, Zone::Graveyard]
            .map(|zone| scenario.add_real_card(player, "Forest", zone, db()))
    };
    let mine = forests(P0);
    let theirs = forests(P1);
    let act_of_treason = scenario.add_real_card(P1, "Act of Treason", Zone::Hand, db());
    add_mana(
        &mut scenario,
        P1,
        &[ManaType::Red, ManaType::Colorless, ManaType::Colorless],
    );
    let mut runner = build_with_active(scenario, P1);

    runner.cast(act_of_treason).target_object(chanter).commit();
    for forest in mine {
        assert_subtypes(&runner, forest, DESERT_FOREST, "P0's, before");
    }
    for forest in theirs {
        assert_subtypes(&runner, forest, FOREST, "P1's, before");
    }

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&chanter].controller, P1);
    for forest in mine {
        assert_subtypes(&runner, forest, FOREST, "P0's, after");
    }
    for forest in theirs {
        assert_subtypes(&runner, forest, DESERT_FOREST, "P1's, after");
    }
}

/// A land card already in the graveyard becomes a Desert card when Dune Chanter
/// enters, not while it is still a spell.
#[test]
fn a_graveyard_land_becomes_a_desert_when_dune_chanter_enters() {
    let mut scenario = board();
    let forest = scenario.add_real_card(P0, "Forest", Zone::Graveyard, db());
    let chanter = add_dune_chanter_to_hand(&mut scenario);
    add_mana(
        &mut scenario,
        P0,
        &[ManaType::Green, ManaType::Colorless, ManaType::Colorless],
    );
    let mut runner = scenario.build();

    runner.cast(chanter).commit();
    assert_zone(&runner, chanter, Zone::Stack, "Dune Chanter is a spell");
    assert_subtypes(&runner, forest, FOREST, "while Dune Chanter is a spell");

    runner.advance_until_stack_empty();
    assert_zone(&runner, chanter, Zone::Battlefield, "it resolved");
    assert_subtypes(&runner, forest, DESERT_FOREST, "after it entered");
}

/// CR 109.5: a land you control but don't own is a Desert only on the
/// battlefield. In its owner's graveyard the owner's Dune Chanter decides.
///
/// P1's Yuma watches that graveyard, so its trigger reports whether the card was
/// a Desert card there. P0's Yuma never sees it (it is not P0's graveyard).
#[test]
fn a_stolen_land_is_a_desert_by_control_then_by_ownership() {
    for owner_has_chanter in [false, true] {
        let mut scenario = board();
        add_dune_chanter(&mut scenario, P0);
        let yuma = add_yuma(&mut scenario, P0);
        add_yuma(&mut scenario, P1);
        let forest = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db());
        // A second land, so P0 chooses which one to sacrifice.
        let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
        let annex = scenario.add_real_card(P0, "Annex", Zone::Hand, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
        if owner_has_chanter {
            add_dune_chanter(&mut scenario, P1);
        }
        add_mana(
            &mut scenario,
            P0,
            &[
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        let mut runner = scenario.build();

        runner.cast(annex).target_object(forest).commit();
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&forest].controller, P0);
        assert_eq!(runner.state().objects[&forest].owner, P1);
        assert_subtypes(&runner, forest, DESERT_FOREST, "controlled by P0");

        attack_to_yuma_prompt(&mut runner, yuma);
        sacrifice_to_yuma(&mut runner, forest, island);

        assert_zone(&runner, forest, Zone::Graveyard, "the sacrificed Forest");
        assert!(
            player(&runner, P1).graveyard.contains(&forest),
            "it goes to its owner's graveyard"
        );
        assert_zone(&runner, bears, Zone::Hand, "P0 drew for the sacrifice");
        let (subtypes, tokens): (&[&str], Vec<PlayerId>) = if owner_has_chanter {
            (DESERT_FOREST, vec![P1])
        } else {
            (FOREST, vec![])
        };
        assert_subtypes(&runner, forest, subtypes, "in P1's graveyard");
        assert_eq!(token_controllers(&runner, "Plant Warrior"), tokens);
    }
}

// ---------------------------------------------------------------------------
// Order against other effects that change land types
// ---------------------------------------------------------------------------

/// CR 613.8a + CR 613.8b: Ashaya changes which permanents are lands, so Dune
/// Chanter's effect depends on Ashaya's and applies after it in either entry
/// order. Ashaya reads only the creature card type, which Desert never changes.
#[test]
fn creatures_ashaya_makes_lands_are_deserts_in_either_entry_order() {
    for chanter_first in [true, false] {
        let mut scenario = board();
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let newer = if chanter_first {
            add_dune_chanter(&mut scenario, P0);
            scenario.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Hand, db())
        } else {
            scenario.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Battlefield, db());
            add_dune_chanter_to_hand(&mut scenario)
        };
        add_mana(&mut scenario, P0, &[ManaType::Green; 5]);
        let mut runner = scenario.build();

        runner.cast(newer).resolve();

        assert_zone(&runner, newer, Zone::Battlefield, "the newer permanent");
        assert_subtypes(
            &runner,
            bears,
            &["Bear", "Forest", "Desert"],
            &format!("Dune Chanter first: {chanter_first}"),
        );
    }
}

/// CR 305.7 + CR 613.7: Jinx's newer "becomes the basic land type" replaces every
/// land type, Desert included. The land stays a land, so there is no dependency.
#[test]
fn a_later_basic_land_type_setter_removes_desert() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let other = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let jinx = scenario.add_real_card(P0, "Jinx", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Blue, ManaType::Colorless]);
    let mut runner = scenario.build();

    runner
        .cast(jinx)
        .target_object(forest)
        .choose_option("Island")
        .resolve();

    assert_subtypes(&runner, forest, &["Island"], "the jinxed Forest");
    assert_subtypes(&runner, other, DESERT_FOREST, "your other Forest");
}

/// CR 305.7 + CR 613.8a: Jinx on Urborg, Tomb of Yawgmoth removes the ability
/// that makes each land a Swamp. That changes the existence of Urborg's effect,
/// so Urborg's effect waits for Jinx's although it is older, and never applies.
#[test]
fn a_basic_land_type_setter_on_urborg_ends_its_effect() {
    let mut scenario = board();
    let urborg = scenario.add_real_card(P0, "Urborg, Tomb of Yawgmoth", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let jinx = scenario.add_real_card(P0, "Jinx", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Blue, ManaType::Colorless]);
    let mut runner = scenario.build();

    let committed = runner
        .cast(jinx)
        .target_object(urborg)
        .choose_option("Island")
        .commit();
    assert_eq!(
        committed.state().objects[&forest].card_types.subtypes,
        ["Forest", "Swamp"],
        "Urborg's effect is live while Jinx is on the stack"
    );
    committed.resolve();

    assert_subtypes(&runner, urborg, &["Island"], "the jinxed Urborg");
    assert_subtypes(&runner, forest, FOREST, "the other land");
}

/// CR 613.8a + CR 205.1: Life and Limb makes each Saproling a land, so Dune
/// Chanter's effect waits for it in either entry order. Life and Limb reads the
/// Forest and Saproling subtypes, which Desert never changes, so the two are no
/// dependency loop.
#[test]
fn saprolings_life_and_limb_makes_lands_are_deserts_in_either_entry_order() {
    for chanter_first in [true, false] {
        let mut scenario = board();
        let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        let sprout = scenario.add_real_card(P0, "Sprout", Zone::Hand, db());
        let newer = if chanter_first {
            add_dune_chanter(&mut scenario, P0);
            scenario.add_real_card(P0, "Life and Limb", Zone::Hand, db())
        } else {
            scenario.add_real_card(P0, "Life and Limb", Zone::Battlefield, db());
            add_dune_chanter_to_hand(&mut scenario)
        };
        add_mana(&mut scenario, P0, &[ManaType::Green; 5]);
        let mut runner = scenario.build();

        runner.cast(sprout).resolve();
        let saprolings: Vec<ObjectId> = runner
            .state()
            .battlefield
            .iter()
            .copied()
            .filter(|id| runner.state().objects[id].is_token)
            .collect();
        let [saproling] = saprolings[..] else {
            panic!("Sprout creates one token, got {saprolings:?}");
        };
        runner.cast(newer).resolve();

        let order = format!("Dune Chanter first: {chanter_first}");
        assert_zone(&runner, newer, Zone::Battlefield, &order);
        assert_subtypes(
            &runner,
            saproling,
            &["Saproling", "Forest", "Desert"],
            &order,
        );
        assert_subtypes(&runner, forest, &["Forest", "Saproling", "Desert"], &order);
    }
}

/// CR 613.8a + CR 205.1a: Imprisoned in the Moon replaces a creature's card types
/// with land, so Dune Chanter's effect waits for it in either entry order.
#[test]
fn a_creature_imprisoned_in_the_moon_is_a_desert_in_either_entry_order() {
    for chanter_first in [true, false] {
        let mut scenario = board();
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let imprisoned = scenario.add_real_card(P0, "Imprisoned in the Moon", Zone::Hand, db());
        let chanter = if chanter_first {
            add_dune_chanter(&mut scenario, P0)
        } else {
            add_dune_chanter_to_hand(&mut scenario)
        };
        let mut mana = vec![ManaType::Blue; 3];
        mana.extend([ManaType::Green; 3]);
        add_mana(&mut scenario, P0, &mana);
        let mut runner = scenario.build();

        runner.cast(imprisoned).target_object(bears).resolve();
        if !chanter_first {
            runner.cast(chanter).resolve();
        }

        let order = format!("Dune Chanter first: {chanter_first}");
        assert_zone(&runner, chanter, Zone::Battlefield, &order);
        assert_core_types(&runner, bears, &[CoreType::Land], &order);
        assert_subtypes(&runner, bears, &["Desert"], &order);
    }
}

/// CR 205.1b + CR 613.8a: "It's still a land" on an animated Treetop Village makes
/// nothing a land that wasn't one, so Dune Chanter's effect doesn't wait for it
/// and stays before Jinx's newer effect on another land.
#[test]
fn animating_a_land_does_not_restore_desert_on_a_jinxed_land() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let village = scenario.add_real_card(P0, "Treetop Village", Zone::Battlefield, db());
    let jinx = scenario.add_real_card(P0, "Jinx", Zone::Hand, db());
    add_mana(
        &mut scenario,
        P0,
        &[
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Colorless,
        ],
    );
    let mut runner = scenario.build();

    runner
        .cast(jinx)
        .target_object(forest)
        .choose_option("Island")
        .resolve();
    runner.activate(village, 1).resolve();

    assert_subtypes(&runner, forest, &["Island"], "the jinxed Forest");
    assert_core_types(
        &runner,
        village,
        &[CoreType::Land, CoreType::Creature],
        "the animated Treetop Village",
    );
    assert_subtypes(&runner, village, &["Desert", "Ape"], "Treetop Village");
}

/// CR 305.7 + CR 613.8a: Blood Moon removes Urborg's ability, so Urborg's effect
/// waits for Blood Moon's in either timestamp order and never applies.
#[test]
fn blood_moon_ends_urborg_in_either_timestamp_order() {
    for urborg_first in [true, false] {
        let mut scenario = board();
        let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        let (urborg_zone, moon_zone) = if urborg_first {
            (Zone::Battlefield, Zone::Hand)
        } else {
            (Zone::Hand, Zone::Battlefield)
        };
        let urborg = scenario.add_real_card(P0, "Urborg, Tomb of Yawgmoth", urborg_zone, db());
        let moon = scenario.add_real_card(P0, "Blood Moon", moon_zone, db());
        add_mana(&mut scenario, P0, &[ManaType::Red; 3]);
        let mut runner = scenario.build();

        if urborg_first {
            let committed = runner.cast(moon).commit();
            assert_eq!(
                committed.state().objects[&forest].card_types.subtypes,
                ["Forest", "Swamp"],
                "Urborg's effect is live while Blood Moon is on the stack"
            );
            committed.resolve();
        } else {
            play_land(&mut runner, urborg);
        }

        let order = format!("Urborg first: {urborg_first}");
        assert_zone(&runner, urborg, Zone::Battlefield, &order);
        assert_zone(&runner, moon, Zone::Battlefield, &order);
        assert_subtypes(&runner, urborg, &["Mountain"], &order);
        assert_subtypes(&runner, forest, FOREST, &order);
    }
}

/// CR 613.8c: Ashaya makes Dune Chanter a nonbasic land, and only then does Blood
/// Moon apply to it. From that point Dune Chanter's effect depends on Blood
/// Moon's, which removes the ability that generates it (CR 305.7). Ashaya loses
/// the ability that sets its power and toughness too; Glorious Anthem keeps it
/// on the battlefield.
#[test]
fn blood_moon_ends_a_dune_chanter_ashaya_makes_a_land() {
    let mut scenario = board();
    let chanter = add_dune_chanter(&mut scenario, P0);
    let ashaya = scenario.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let moon = scenario.add_real_card(P0, "Blood Moon", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Red; 3]);
    let mut runner = scenario.build();

    let committed = runner.cast(moon).commit();
    assert_eq!(
        committed.state().objects[&chanter].card_types.subtypes,
        ["Plant", "Druid", "Forest", "Desert"],
        "both effects are live while Blood Moon is on the stack"
    );
    committed.resolve();

    assert_subtypes(
        &runner,
        chanter,
        &["Plant", "Druid", "Mountain"],
        "Dune Chanter",
    );
    assert_subtypes(&runner, ashaya, &["Elemental", "Mountain"], "Ashaya");
    assert_subtypes(&runner, forest, FOREST, "the basic Forest");
}

/// CR 305.7 + CR 613.8a: Song of the Dryads on Dune Chanter sets its land type,
/// so Dune Chanter's older effect waits for the Song's and never applies.
#[test]
fn song_of_the_dryads_on_dune_chanter_ends_its_effect() {
    let mut scenario = board();
    let chanter = add_dune_chanter(&mut scenario, P0);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Green; 3]);
    let mut runner = scenario.build();

    let committed = runner.cast(song).target_object(chanter).commit();
    assert_eq!(
        committed.state().objects[&forest].card_types.subtypes,
        DESERT_FOREST,
        "Dune Chanter's effect is live while the Song is on the stack"
    );
    committed.resolve();

    assert_core_types(&runner, chanter, &[CoreType::Land], "Dune Chanter");
    assert_subtypes(&runner, chanter, FOREST, "Dune Chanter");
    assert_subtypes(&runner, forest, FOREST, "the other land");
}

/// CR 613.8a: dependencies between other printed effects that change types stay.
/// Each row's first card reads what the second writes, and is the older one.
#[test]
fn an_older_effect_waits_for_the_newer_one_that_changes_what_it_applies_to() {
    // Kormus Bell reads the Swamp subtype Urborg adds.
    let mut scenario = board();
    scenario.add_real_card(P0, "Kormus Bell", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let urborg = scenario.add_real_card(P0, "Urborg, Tomb of Yawgmoth", Zone::Hand, db());
    let mut runner = scenario.build();
    play_land(&mut runner, urborg);
    assert_subtypes(&runner, forest, &["Forest", "Swamp"], "with Urborg");
    assert_core_types(
        &runner,
        forest,
        &[CoreType::Land, CoreType::Creature],
        "Kormus Bell animates the new Swamp",
    );

    // Blood Moon reads the land card type Ashaya adds. Ashaya loses its abilities
    // (CR 305.7); Glorious Anthem keeps its toughness above 0.
    let mut scenario = board();
    scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Blood Moon", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let ashaya = scenario.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Green; 5]);
    let mut runner = scenario.build();
    runner.cast(ashaya).resolve();
    assert_core_types(
        &runner,
        bears,
        &[CoreType::Creature, CoreType::Land],
        "Ashaya makes Grizzly Bears a land",
    );
    assert_subtypes(&runner, bears, &["Bear", "Mountain"], "under Blood Moon");

    // Life and Limb reads the Forest subtype Song of the Dryads sets. The Song
    // reads only "permanent", which Life and Limb never changes.
    let mut scenario = board();
    scenario.add_real_card(P0, "Life and Limb", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Green; 3]);
    let mut runner = scenario.build();
    runner.cast(song).target_object(bears).resolve();
    assert_core_types(
        &runner,
        bears,
        &[CoreType::Land, CoreType::Creature],
        "Life and Limb animates the new Forest",
    );
    assert_subtypes(&runner, bears, &["Forest", "Saproling"], "the new Forest");
}

/// CR 305.7 + CR 613.7: Song of the Dryads on a land makes nothing a land that
/// wasn't one, so Dune Chanter's older effect doesn't depend on the Song's. The
/// Song applies last and replaces Desert.
#[test]
fn song_of_the_dryads_on_your_land_removes_desert() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let enchanted = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let other = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Green; 3]);
    let mut runner = scenario.build();

    runner.cast(song).target_object(enchanted).resolve();

    assert_zone(&runner, song, Zone::Battlefield, "the Song");
    assert_subtypes(&runner, enchanted, FOREST, "the enchanted Forest");
    assert_subtypes(&runner, other, DESERT_FOREST, "your other Forest");
}

/// Song of the Dryads on your creature does make it a land, so Dune Chanter's
/// older effect waits for the Song's and adds Desert to the new Forest.
#[test]
fn song_of_the_dryads_on_your_creature_makes_it_a_desert() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Green; 3]);
    let mut runner = scenario.build();

    runner.cast(song).target_object(bears).resolve();

    assert_core_types(&runner, bears, &[CoreType::Land], "the enchanted Bears");
    assert_subtypes(&runner, bears, DESERT_FOREST, "the enchanted Bears");
}

/// P0's Dune Chanter and two Forests, one of them made an Island by Jinx on P1's
/// turn. P1 then cast a card whose effect is newer than Jinx's.
struct JinxedBoard {
    runner: GameRunner,
    jinxed: ObjectId,
    /// P1's permanent the newer effect applies to.
    companion: ObjectId,
}

/// Builds a [`JinxedBoard`] where P1 casts `newer`, on `companion` if it targets.
/// Asserts what every such board shares. The newer effect makes no permanent of
/// P0's a land that wasn't one, so Dune Chanter's effect doesn't depend on it
/// (CR 613.8a) and stays before Jinx's (CR 613.7).
#[track_caller]
fn jinx_a_forest_then_cast(
    newer: &str,
    mana: &[ManaType],
    companion: &str,
    targets_companion: bool,
    other_forest: &[&str],
) -> JinxedBoard {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let jinxed = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let other = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let jinx = scenario.add_real_card(P0, "Jinx", Zone::Hand, db());
    let companion = scenario.add_real_card(P1, companion, Zone::Battlefield, db());
    let newer = scenario.add_real_card(P1, newer, Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::Blue, ManaType::Colorless]);
    add_mana(&mut scenario, P1, mana);
    let mut runner = build_with_active(scenario, P1);
    know_every_creature_type(&mut runner);

    pass(&mut runner);
    runner
        .cast(jinx)
        .target_object(jinxed)
        .choose_option("Island")
        .resolve();
    assert_subtypes(&runner, jinxed, &["Island"], "before the newer effect");
    if runner.state().waiting_for == (WaitingFor::Priority { player: P0 }) {
        pass(&mut runner);
    }
    let mut cast = runner.cast(newer);
    if targets_companion {
        cast = cast.target_object(companion);
    }
    cast.resolve();

    assert_zone(&runner, newer, Zone::Battlefield, "P1's card");
    assert_subtypes(&runner, jinxed, &["Island"], "the jinxed Forest");
    assert_subtypes(&runner, other, other_forest, "your other Forest");
    JinxedBoard {
        runner,
        jinxed,
        companion,
    }
}

/// Imprisoned in the Moon replaces the card types of P1's creature.
#[test]
fn imprisoning_an_opponents_creature_does_not_restore_desert() {
    let JinxedBoard {
        runner, companion, ..
    } = jinx_a_forest_then_cast(
        "Imprisoned in the Moon",
        &[ManaType::Blue; 3],
        "Grizzly Bears",
        true,
        DESERT_FOREST,
    );
    assert_core_types(&runner, companion, &[CoreType::Land], "P1's Bears");
    assert_subtypes(&runner, companion, &[], "P1's Bears");
}

/// Darksteel Mutation replaces card types too, with types Dune Chanter's effect
/// doesn't read.
#[test]
fn darksteel_mutation_does_not_restore_desert() {
    let JinxedBoard {
        runner, companion, ..
    } = jinx_a_forest_then_cast(
        "Darksteel Mutation",
        &[ManaType::White; 2],
        "Grizzly Bears",
        true,
        DESERT_FOREST,
    );
    assert_core_types(
        &runner,
        companion,
        &[CoreType::Artifact, CoreType::Creature],
        "P1's Bears",
    );
    assert_subtypes(&runner, companion, &["Insect"], "P1's Bears");
}

/// Awaken the Ancient says "It's still a land" of an enchanted Mountain, which is
/// a land already (CR 205.1b).
#[test]
fn awaken_the_ancient_does_not_restore_desert() {
    let JinxedBoard {
        runner, companion, ..
    } = jinx_a_forest_then_cast(
        "Awaken the Ancient",
        &[ManaType::Red; 4],
        "Mountain",
        true,
        DESERT_FOREST,
    );
    assert_core_types(
        &runner,
        companion,
        &[CoreType::Land, CoreType::Creature],
        "P1's Mountain",
    );
    assert_subtypes(&runner, companion, &["Mountain", "Giant"], "P1's Mountain");
}

/// P1's Ashaya makes only P1's creatures lands.
#[test]
fn an_opponents_ashaya_does_not_restore_desert() {
    let JinxedBoard {
        runner, companion, ..
    } = jinx_a_forest_then_cast(
        "Ashaya, Soul of the Wild",
        &[ManaType::Green; 5],
        "Grizzly Bears",
        false,
        DESERT_FOREST,
    );
    assert_core_types(
        &runner,
        companion,
        &[CoreType::Creature, CoreType::Land],
        "P1's Bears",
    );
    assert_subtypes(&runner, companion, &["Bear", "Forest"], "P1's Bears");
}

/// P1's Toph makes only P1's artifacts lands.
#[test]
fn an_opponents_toph_does_not_restore_desert() {
    let JinxedBoard {
        runner, companion, ..
    } = jinx_a_forest_then_cast(
        "Toph, the First Metalbender",
        &[
            ManaType::Red,
            ManaType::Green,
            ManaType::White,
            ManaType::White,
        ],
        "Sol Ring",
        false,
        DESERT_FOREST,
    );
    assert_core_types(
        &runner,
        companion,
        &[CoreType::Artifact, CoreType::Land],
        "P1's Sol Ring",
    );
    assert_subtypes(&runner, companion, &[], "P1's Sol Ring");
}

/// Life and Limb applies to every Forest and Saproling, but with no Saproling
/// everything it applies to is a land already. The jinxed land is no Forest when
/// Life and Limb applies.
#[test]
fn life_and_limb_without_a_saproling_does_not_restore_desert() {
    let JinxedBoard {
        runner,
        jinxed,
        companion,
    } = jinx_a_forest_then_cast(
        "Life and Limb",
        &[ManaType::Green; 4],
        "Forest",
        false,
        &["Forest", "Desert", "Saproling"],
    );
    assert_core_types(&runner, jinxed, &[CoreType::Land], "the jinxed Forest");
    assert_core_types(
        &runner,
        companion,
        &[CoreType::Land, CoreType::Creature],
        "P1's Forest",
    );
    assert_subtypes(&runner, companion, &["Forest", "Saproling"], "P1's Forest");
}

/// Your own Toph does make your artifact a land, so Dune Chanter's older effect
/// waits for Toph's.
#[test]
fn an_artifact_your_toph_makes_a_land_is_a_desert() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db());
    let toph = scenario.add_real_card(P0, "Toph, the First Metalbender", Zone::Hand, db());
    add_mana(
        &mut scenario,
        P0,
        &[
            ManaType::Red,
            ManaType::Green,
            ManaType::White,
            ManaType::White,
        ],
    );
    let mut runner = scenario.build();

    runner.cast(toph).resolve();

    assert_core_types(
        &runner,
        ring,
        &[CoreType::Artifact, CoreType::Land],
        "your Sol Ring",
    );
    assert_subtypes(&runner, ring, &["Desert"], "your Sol Ring");
}

/// CR 613.8a: Toph reads the artifact card type Darksteel Mutation gives your
/// Bears, so Toph's older effect waits for the Mutation's.
#[test]
fn toph_waits_for_darksteel_mutation_to_make_an_artifact() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Toph, the First Metalbender", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::White; 2]);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);

    runner.cast(mutation).target_object(bears).resolve();

    assert_core_types(
        &runner,
        bears,
        &[CoreType::Artifact, CoreType::Creature, CoreType::Land],
        "the mutated Bears",
    );
    assert_subtypes(&runner, bears, &["Insect"], "the mutated Bears");
}

/// CR 613.7 + CR 613.8a: Imprisoned in the Moon on an opponent's creature gives
/// Prismatic Omen no new land, so the Omen's effect stays before Ultima's newer
/// one and the blighted land keeps no land type.
#[test]
fn imprisoned_in_the_moon_does_not_restore_types_ultima_removed() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Prismatic Omen", Zone::Battlefield, db());
    let ultima = scenario.add_real_card(P0, "Ultima, Origin of Oblivion", Zone::Battlefield, db());
    let blighted = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let other = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    }
    let imprisoned = scenario.add_real_card(P0, "Imprisoned in the Moon", Zone::Hand, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(ultima, AttackTarget::Player(P1))])
        .expect("Ultima attacks");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(blighted)),
        })
        .expect("your Forest is a legal target");
    runner.advance_until_stack_empty();
    let every_basic_type = ["Forest", "Plains", "Island", "Swamp", "Mountain"];
    assert_subtypes(&runner, blighted, &[], "blighted, before Imprisoned");
    assert_subtypes(&runner, other, &every_basic_type, "before Imprisoned");

    pass_until(&mut runner, "P0's second main phase", |r| {
        r.state().phase == Phase::PostCombatMain
            && r.state().waiting_for == (WaitingFor::Priority { player: P0 })
    });
    runner.cast(imprisoned).target_object(bears).resolve();

    assert_core_types(&runner, bears, &[CoreType::Land], "P1's Bears");
    assert_subtypes(&runner, blighted, &[], "the blighted Forest");
    assert_subtypes(&runner, other, &every_basic_type, "your other Forest");
}

/// CR 205.1a + CR 613.7: Darksteel Mutation on your creature leaves it a
/// creature, so Arcane Adaptation's older effect doesn't depend on the
/// Mutation's, which removes the chosen type.
#[test]
fn darksteel_mutation_removes_the_type_arcane_adaptation_added() {
    let mut scenario = board();
    let adaptation = scenario.add_real_card(P0, "Arcane Adaptation", Zone::Hand, db());
    let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db());
    let mutated = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let other = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let mut mana = vec![ManaType::Blue; 3];
    mana.extend([ManaType::White; 2]);
    add_mana(&mut scenario, P0, &mana);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);

    runner.cast(adaptation).choose_option("Elf").resolve();
    assert_subtypes(&runner, mutated, &["Bear", "Elf"], "before the Mutation");
    runner.cast(mutation).target_object(mutated).resolve();

    assert_core_types(
        &runner,
        mutated,
        &[CoreType::Artifact, CoreType::Creature],
        "the mutated Bears",
    );
    assert_subtypes(&runner, mutated, &["Insect"], "the mutated Bears");
    assert_subtypes(&runner, other, &["Bear", "Elf"], "your other Bears");
}

/// CR 613.8a: Awaken the Ancient makes your Mountain a creature, so Arcane
/// Adaptation's older effect waits for it.
#[test]
fn arcane_adaptation_waits_for_awaken_the_ancient_to_make_a_creature() {
    let mut scenario = board();
    let adaptation = scenario.add_real_card(P0, "Arcane Adaptation", Zone::Hand, db());
    let awaken = scenario.add_real_card(P0, "Awaken the Ancient", Zone::Hand, db());
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db());
    let mut mana = vec![ManaType::Blue; 3];
    mana.extend([ManaType::Red; 4]);
    add_mana(&mut scenario, P0, &mana);
    let mut runner = scenario.build();

    runner.cast(adaptation).choose_option("Elf").resolve();
    assert_subtypes(&runner, mountain, &["Mountain"], "not a creature yet");
    runner.cast(awaken).target_object(mountain).resolve();

    assert_subtypes(
        &runner,
        mountain,
        &["Mountain", "Giant", "Elf"],
        "the awakened Mountain",
    );
}

/// CR 613.8a + CR 613.8c: whether one effect waits for another is read from the
/// whole battlefield, also when only a new permanent is being evaluated. March of
/// the Machines makes your legendary artifact a creature, so Xenograft's older
/// effect waits for it and applies after Curse of Conformity's, which reads only
/// nonlegendary creatures and waits for nothing. A creature that resolves later
/// gets the same order as the one already there.
#[test]
fn a_permanent_that_enters_later_follows_the_same_order() {
    let mut scenario = board();
    let xenograft = scenario.add_real_card(P0, "Xenograft", Zone::Hand, db());
    let curse = scenario.add_real_card(P0, "Curse of Conformity", Zone::Hand, db());
    let march = scenario.add_real_card(P0, "March of the Machines", Zone::Hand, db());
    let thumb = scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db());
    let old_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let new_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut mana = vec![ManaType::Blue; 9];
    mana.extend([ManaType::White; 5]);
    mana.extend([ManaType::Green; 2]);
    add_mana(&mut scenario, P0, &mana);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);

    runner.cast(xenograft).choose_option("Elf").resolve();
    assert_subtypes(&runner, old_bears, &["Bear", "Elf"], "under Xenograft");
    runner.cast(curse).target_player(P0).resolve();
    assert_subtypes(&runner, old_bears, &[], "the Curse is newer");
    runner.cast(march).resolve();
    assert_subtypes(&runner, thumb, &["Elf"], "the animated Krark's Thumb");
    assert_subtypes(
        &runner,
        old_bears,
        &["Elf"],
        "Xenograft waits for the March",
    );

    runner.cast(new_bears).resolve();

    assert_zone(&runner, new_bears, Zone::Battlefield, "the new Bears");
    assert_subtypes(&runner, new_bears, &["Elf"], "the new Bears");
}

/// CR 613.8a: Starfield of Nyx needs five enchantments, and Gliding Licid's newer
/// effect makes the Licid the fifth. As an Aura the Licid is not one Starfield
/// animates, but it changes whether Starfield animates the others, so Starfield's
/// older effect waits for it.
#[test]
fn starfield_of_nyx_waits_for_the_licid_that_becomes_the_fifth_enchantment() {
    for other_enchantments in [2, 3] {
        let mut scenario = board();
        let starfield = scenario.add_real_card(P0, "Starfield of Nyx", Zone::Battlefield, db());
        let anthems: Vec<ObjectId> = (0..other_enchantments)
            .map(|_| scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db()))
            .collect();
        let licid = scenario.add_real_card(P0, "Gliding Licid", Zone::Battlefield, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        add_mana(&mut scenario, P0, &[ManaType::Blue]);
        let mut runner = scenario.build();

        runner.activate(licid, 0).target_object(bears).resolve();

        let what = format!("{other_enchantments} other enchantments");
        assert_core_types(&runner, licid, &[CoreType::Enchantment], &what);
        assert_subtypes(&runner, licid, &["Aura"], &what);
        assert_core_types(&runner, starfield, &[CoreType::Enchantment], &what);
        let expected: &[CoreType] = if other_enchantments == 3 {
            &[CoreType::Enchantment, CoreType::Creature]
        } else {
            &[CoreType::Enchantment]
        };
        for anthem in anthems {
            assert_core_types(&runner, anthem, expected, &what);
        }
    }
}

/// The same order with Maskwood Nexus, whose effect gives your creatures every
/// creature type (CR 205.3m). Crewing the legendary Heart of Kiran makes it a
/// creature, so the Nexus's older effect waits for the crew effect and applies
/// after Curse of Conformity's.
#[test]
fn a_permanent_that_enters_later_follows_the_same_order_under_maskwood_nexus() {
    let mut scenario = board();
    let nexus = scenario.add_real_card(P0, "Maskwood Nexus", Zone::Hand, db());
    let curse = scenario.add_real_card(P0, "Curse of Conformity", Zone::Hand, db());
    let kiran = scenario.add_real_card(P0, "Heart of Kiran", Zone::Battlefield, db());
    let old_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let new_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut mana = vec![ManaType::Colorless; 4];
    mana.extend([ManaType::White; 5]);
    mana.extend([ManaType::Green; 2]);
    add_mana(&mut scenario, P0, &mana);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);
    let sorted_types = |types: &[String]| {
        let mut types = types.to_vec();
        types.sort();
        types
    };
    let every_type = sorted_types(db().creature_type_vocabulary());
    let types_of = |runner: &GameRunner, id: ObjectId| {
        sorted_types(&runner.state().objects[&id].card_types.subtypes)
    };

    runner.cast(nexus).resolve();
    assert_eq!(types_of(&runner, old_bears), every_type, "under the Nexus");
    runner.cast(curse).target_player(P0).resolve();
    assert_subtypes(&runner, old_bears, &[], "the Curse is newer");
    for creature_ids in [vec![], vec![old_bears]] {
        runner
            .act(GameAction::CrewVehicle {
                vehicle_id: kiran,
                creature_ids,
            })
            .expect("a 3/3 crews Heart of Kiran");
    }
    runner.advance_until_stack_empty();
    assert_core_types(
        &runner,
        kiran,
        &[CoreType::Artifact, CoreType::Creature],
        "the crewed Heart of Kiran",
    );
    assert_eq!(types_of(&runner, old_bears), every_type, "after the crew");

    runner.cast(new_bears).resolve();

    assert_zone(&runner, new_bears, Zone::Battlefield, "the new Bears");
    assert_eq!(types_of(&runner, new_bears), every_type, "the new Bears");
}

// ---------------------------------------------------------------------------
// A permanent that enters after the source of an effect lost its ability
// ---------------------------------------------------------------------------

/// Adds `P0`'s Verdant Kraken, which makes a Forest Tentacle land token each
/// upkeep, and a library for each player to draw from.
fn add_verdant_kraken(scenario: &mut GameScenario) {
    scenario.add_real_card(P0, "Verdant Kraken", Zone::Battlefield, db());
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db());
        }
    }
}

/// The battlefield tokens.
fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token)
        .collect()
}

/// Passes from P0's main phase to P1's upkeep, without attacking, and resolves the
/// Kraken's trigger. The board has no token before that.
#[track_caller]
fn make_kraken_token(runner: &mut GameRunner) -> ObjectId {
    assert_eq!(tokens(runner), [], "no token yet");
    pass_until(runner, "a declaration of attackers", |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    runner
        .declare_attackers(&[])
        .expect("attacking is optional");
    pass_until(runner, "the Kraken's token", |r| !tokens(r).is_empty());
    let made = tokens(runner);
    assert_eq!(made.len(), 1, "one upkeep makes one token");
    made[0]
}

/// CR 613.6: Darksteel Mutation removes Dune Chanter's abilities in layer 6, but
/// the Desert effect started to apply in layer 4, so a land that enters afterwards
/// is still a Desert. The same holds for a Clone of a Dune Chanter that has died,
/// which has no static ability printed.
#[test]
fn a_land_that_enters_after_dune_chanter_was_mutated_is_a_desert() {
    for cloned in [false, true] {
        let mut scenario = board();
        let original = add_dune_chanter(&mut scenario, if cloned { P1 } else { P0 });
        let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db());
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db());
        let old = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        add_verdant_kraken(&mut scenario);
        let mut mana = vec![ManaType::Blue; 6];
        mana.extend([ManaType::Red; 6]);
        mana.extend([ManaType::White; 6]);
        add_mana(&mut scenario, P0, &mana);
        let mut runner = scenario.build();
        know_every_creature_type(&mut runner);
        let board = format!("cloned: {cloned}");

        let chanter = if cloned {
            runner
                .cast(clone)
                .replacement_choice(0)
                .copy_target(original)
                .resolve();
            assert_eq!(runner.state().objects[&clone].name, "Dune Chanter");
            runner.cast(bolt).target_object(original).resolve();
            assert_zone(
                &runner,
                original,
                Zone::Graveyard,
                "the Dune Chanter copied",
            );
            clone
        } else {
            original
        };
        runner.cast(mutation).target_object(chanter).resolve();
        assert_subtypes(&runner, chanter, &["Insect"], &board);
        assert_subtypes(&runner, old, DESERT_FOREST, &board);
        let new = make_kraken_token(&mut runner);

        assert_subtypes(&runner, new, &["Forest", "Tentacle", "Desert"], &board);
        assert_subtypes(&runner, old, DESERT_FOREST, &board);
    }
}

/// CR 613.6: the same for Ashaya, whose effect also adds a card type.
#[test]
fn a_creature_that_enters_after_ashaya_was_mutated_is_a_forest_land() {
    let mut scenario = board();
    let ashaya = scenario.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Battlefield, db());
    let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let new = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db());
    let mut mana = vec![ManaType::White; 2];
    mana.extend([ManaType::Green; 2]);
    add_mana(&mut scenario, P0, &mana);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);

    runner.cast(mutation).target_object(ashaya).resolve();
    assert_subtypes(&runner, old, &["Bear", "Forest"], "the older Bears");
    runner.cast(new).resolve();

    assert_zone(&runner, new, Zone::Battlefield, "the new Bears");
    for (id, what) in [(old, "the older Bears"), (new, "the new Bears")] {
        assert_subtypes(&runner, id, &["Bear", "Forest"], what);
        assert_core_types(&runner, id, &[CoreType::Creature, CoreType::Land], what);
    }
}

/// CR 613.6 + CR 305.7: a land-type setting removes abilities in layer 4 already.
/// Ashaya's effect applied before Blood Moon's, which it made apply to Ashaya, so
/// a creature that enters is a land and then a Mountain. Glorious Anthem keeps
/// Ashaya on the battlefield.
#[test]
fn a_creature_that_enters_after_blood_moon_ended_ashaya_is_a_mountain() {
    let mut scenario = board();
    let ashaya = scenario.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db());
    let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let new = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let moon = scenario.add_real_card(P0, "Blood Moon", Zone::Hand, db());
    let mut mana = vec![ManaType::Red; 3];
    mana.extend([ManaType::Green; 2]);
    add_mana(&mut scenario, P0, &mana);
    let mut runner = scenario.build();

    runner.cast(moon).resolve();
    assert_subtypes(&runner, ashaya, &["Elemental", "Mountain"], "Ashaya");
    assert_subtypes(&runner, old, &["Bear", "Mountain"], "the older Bears");
    runner.cast(new).resolve();

    assert_zone(&runner, new, Zone::Battlefield, "the new Bears");
    assert_subtypes(&runner, old, &["Bear", "Mountain"], "the older Bears");
    assert_subtypes(&runner, new, &["Bear", "Mountain"], "the new Bears");
}

/// CR 613.6: Imprisoned in the Moon removes Urborg's ability in layer 6, after
/// Urborg's effect applied. Blood Moon would remove it in layer 4, before.
#[test]
fn a_land_that_enters_after_urborg_was_imprisoned_is_a_swamp() {
    let mut scenario = board();
    let urborg = scenario.add_real_card(P0, "Urborg, Tomb of Yawgmoth", Zone::Battlefield, db());
    let old = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let imprisoned = scenario.add_real_card(P0, "Imprisoned in the Moon", Zone::Hand, db());
    add_verdant_kraken(&mut scenario);
    add_mana(&mut scenario, P0, &[ManaType::Blue; 3]);
    let mut runner = scenario.build();

    runner.cast(imprisoned).target_object(urborg).resolve();
    assert_eq!(
        runner.state().objects[&urborg].static_definitions.len(),
        0,
        "Urborg lost its ability"
    );
    assert_subtypes(&runner, old, &["Forest", "Swamp"], "the older land");
    let new = make_kraken_token(&mut runner);

    assert_subtypes(&runner, new, &["Forest", "Tentacle", "Swamp"], "the token");
    assert_subtypes(&runner, old, &["Forest", "Swamp"], "the older land");
}

/// CR 613.6: color, layer 5. Painter's Servant loses its ability in layer 6.
#[test]
fn a_token_that_enters_after_painters_servant_was_mutated_has_the_chosen_color() {
    let mut scenario = board();
    let servant = scenario.add_real_card(P0, "Painter's Servant", Zone::Hand, db());
    let old = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db());
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::White; 6]);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);
    let colors = |r: &GameRunner, id: ObjectId| r.state().objects[&id].color.clone();

    runner.cast(servant).choose_option("Blue").resolve();
    runner.cast(mutation).target_object(servant).resolve();
    assert_eq!(colors(&runner, old), [ManaColor::Green, ManaColor::Blue]);
    runner.cast(alarm).resolve();

    let soldiers = tokens(&runner);
    assert_eq!(soldiers.len(), 2);
    for soldier in soldiers {
        assert_eq!(
            colors(&runner, soldier),
            [ManaColor::White, ManaColor::Blue]
        );
    }
    assert_eq!(colors(&runner, old), [ManaColor::Green, ManaColor::Blue]);
}

/// CR 613.6: an effect with parts in two layers. Kudo's "are Bears" applied in
/// layer 4, so its "base power and toughness 2/2" applies in layer 7b too.
#[test]
fn a_token_that_enters_after_kudo_was_mutated_is_a_two_two_bear() {
    let mut scenario = board();
    let kudo = scenario.add_real_card(P0, "Kudo, King Among Bears", Zone::Battlefield, db());
    let old = scenario.add_real_card(P0, "Goblin Piker", Zone::Battlefield, db());
    let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db());
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::White; 4]);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);

    runner.cast(mutation).target_object(kudo).resolve();
    assert_subtypes(
        &runner,
        old,
        &["Goblin", "Warrior", "Bear"],
        "the older Goblin",
    );
    assert_power_toughness(&runner, old, (2, 2), "the older Goblin");
    runner.cast(alarm).resolve();

    let soldiers = tokens(&runner);
    assert_eq!(soldiers.len(), 2);
    for soldier in soldiers {
        assert_subtypes(&runner, soldier, &["Soldier", "Bear"], "a new Soldier");
        assert_power_toughness(&runner, soldier, (2, 2), "a new Soldier");
    }
}

/// CR 613.6: Opalescence makes Humility a creature, so Humility removes its own
/// ability in layer 6. Its effect has started by then and applies to a creature
/// that enters.
#[test]
fn a_creature_that_enters_after_humility_removed_its_own_ability_is_a_one_one() {
    let mut scenario = board();
    let humility = scenario.add_real_card(P0, "Humility", Zone::Battlefield, db());
    let old = scenario.add_real_card(P0, "Hearthfire Hobgoblin", Zone::Battlefield, db());
    let new = scenario.add_real_card(P0, "Hearthfire Hobgoblin", Zone::Hand, db());
    let opalescence = scenario.add_real_card(P0, "Opalescence", Zone::Hand, db());
    add_mana(&mut scenario, P0, &[ManaType::White; 7]);
    let mut runner = scenario.build();

    runner.cast(opalescence).resolve();
    assert_core_types(
        &runner,
        humility,
        &[CoreType::Enchantment, CoreType::Creature],
        "Humility",
    );
    assert_eq!(
        runner.state().objects[&humility].static_definitions.len(),
        0,
        "Humility lost its ability"
    );
    runner.cast(new).resolve();

    assert_zone(&runner, new, Zone::Battlefield, "the new Hobgoblin");
    for (id, what) in [(old, "the older Hobgoblin"), (new, "the new Hobgoblin")] {
        assert_power_toughness(&runner, id, (1, 1), what);
        assert_eq!(runner.state().objects[&id].keywords, [], "{what}");
    }
}

/// CR 613.8a: an ability lost before its effect started leaves nothing for a new
/// permanent, and the board needs no full layer pass when one enters: the effect
/// depended on the one that removed the ability (Blood Moon on Urborg, Song of the
/// Dryads on Dune Chanter), or the enchanted creature had no static ability.
#[test]
fn an_effect_that_never_started_needs_no_full_layer_pass() {
    enum Loss {
        BloodMoonOnUrborg,
        SongOnDuneChanter,
        MutationOnBears,
    }
    for (loss, token_types) in [
        (Loss::BloodMoonOnUrborg, vec!["Tentacle", "Mountain"]),
        (Loss::SongOnDuneChanter, vec!["Forest", "Tentacle"]),
        (Loss::MutationOnBears, vec!["Forest", "Tentacle"]),
    ] {
        let mut scenario = board();
        let old = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        let (source, remover, mana) = match loss {
            Loss::BloodMoonOnUrborg => (
                scenario.add_real_card(P0, "Urborg, Tomb of Yawgmoth", Zone::Battlefield, db()),
                "Blood Moon",
                ManaType::Red,
            ),
            Loss::SongOnDuneChanter => (
                add_dune_chanter(&mut scenario, P0),
                "Song of the Dryads",
                ManaType::Green,
            ),
            Loss::MutationOnBears => (
                scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db()),
                "Darksteel Mutation",
                ManaType::White,
            ),
        };
        let spell = scenario.add_real_card(P0, remover, Zone::Hand, db());
        add_verdant_kraken(&mut scenario);
        add_mana(&mut scenario, P0, &[mana; 3]);
        let mut runner = scenario.build();
        know_every_creature_type(&mut runner);

        let cast = runner.cast(spell);
        match loss {
            Loss::BloodMoonOnUrborg => cast.resolve(),
            Loss::SongOnDuneChanter | Loss::MutationOnBears => cast.target_object(source).resolve(),
        };
        assert_eq!(
            runner.state().objects[&source].static_definitions.len(),
            0,
            "{remover}"
        );
        assert_subtypes(&runner, old, FOREST, remover);

        perf_counters::reset();
        let new = make_kraken_token(&mut runner);
        let counters = perf_counters::snapshot();

        assert_subtypes(&runner, new, &token_types, remover);
        assert_eq!(
            (counters.layers_incremental, counters.layers_escalated),
            (1, 0),
            "{remover}"
        );
    }
}

/// Goblin Chieftain's effect starts in layer 6, where Darksteel Mutation removes
/// the ability, so a Goblin that enters gets nothing from it (CR 613.8a) and needs
/// no full layer pass.
#[test]
fn a_goblin_that_enters_after_its_chieftain_was_mutated_gets_nothing() {
    let mut scenario = board();
    let chieftain = scenario.add_real_card(P0, "Goblin Chieftain", Zone::Battlefield, db());
    let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db());
    let new = scenario.add_real_card(P0, "Goblin Piker", Zone::Hand, db());
    let mut mana = vec![ManaType::White; 2];
    mana.extend([ManaType::Red; 2]);
    add_mana(&mut scenario, P0, &mana);
    let mut runner = scenario.build();
    know_every_creature_type(&mut runner);

    runner.cast(mutation).target_object(chieftain).resolve();
    assert_subtypes(&runner, chieftain, &["Insect"], "the mutated Chieftain");
    runner.cast(new).commit();
    perf_counters::reset();
    runner.advance_until_stack_empty();
    let counters = perf_counters::snapshot();

    assert_zone(&runner, new, Zone::Battlefield, "the new Goblin");
    assert_power_toughness(&runner, new, (2, 1), "the new Goblin");
    assert_eq!(runner.state().objects[&new].keywords, []);
    assert_eq!(
        (counters.layers_incremental, counters.layers_escalated),
        (1, 0)
    );
}

// ---------------------------------------------------------------------------
// Cards that read the Desert type
// ---------------------------------------------------------------------------

/// "Whenever a Desert card is put into your graveyard from anywhere": a milled
/// Forest is one, a milled nonland card is not.
#[test]
fn a_milled_land_triggers_a_desert_card_watcher() {
    let mut scenario = board();
    let chanter = add_dune_chanter(&mut scenario, P0);
    add_yuma(&mut scenario, P0);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Library, db());
    let mut runner = scenario.build();
    assert_eq!(library(&runner, P0), vec![forest, bears, island]);

    activate_mill(&mut runner, chanter);
    runner.advance_until_stack_empty();

    assert_zone(&runner, forest, Zone::Graveyard, "milled Forest");
    assert_zone(&runner, bears, Zone::Graveyard, "milled Grizzly Bears");
    assert_eq!(token_controllers(&runner, "Plant Warrior"), vec![P0]);
}

/// A sacrificed Forest is a Desert before and after it moves, so it triggers the
/// watcher. `a_stolen_land_is_a_desert_by_control_then_by_ownership` is the test
/// that tells a graveyard read from a battlefield read.
#[test]
fn a_sacrificed_land_triggers_a_desert_card_watcher() {
    let board_with_yuma = || {
        let mut scenario = board();
        add_dune_chanter(&mut scenario, P0);
        let yuma = add_yuma(&mut scenario, P0);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
        let mut runner = scenario.build();
        attack_to_yuma_prompt(&mut runner, yuma);
        (runner, forest, island, bears)
    };

    let (mut runner, forest, island, bears) = board_with_yuma();
    sacrifice_to_yuma(&mut runner, forest, island);
    assert_zone(&runner, forest, Zone::Graveyard, "the sacrificed Forest");
    assert_zone(&runner, bears, Zone::Hand, "the card drawn for it");
    assert_eq!(token_controllers(&runner, "Plant Warrior"), vec![P0]);

    let (mut runner, forest, _, bears) = board_with_yuma();
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining must be legal");
    runner.advance_until_stack_empty();
    assert_zone(&runner, forest, Zone::Battlefield, "nothing sacrificed");
    assert_zone(&runner, bears, Zone::Library, "nothing drawn");
    assert_eq!(token_controllers(&runner, "Plant Warrior"), vec![]);
}

/// Ramunap Hydra counts a Desert you control and a Desert card in your graveyard
/// separately, so each half of Dune Chanter's subject shows in its size.
#[test]
fn ramunap_hydra_sees_the_battlefield_and_the_graveyard_desert() {
    for (with_chanter, with_graveyard_forest, size) in
        [(true, true, 5), (true, false, 4), (false, true, 3)]
    {
        let mut scenario = board();
        if with_chanter {
            add_dune_chanter(&mut scenario, P0);
        }
        let hydra = add_ramunap_hydra(&mut scenario);
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        if with_graveyard_forest {
            scenario.add_real_card(P0, "Forest", Zone::Graveyard, db());
        }
        let mut runner = scenario.build();

        pass(&mut runner);

        let object = &runner.state().objects[&hydra];
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (Some(size), Some(size)),
            "Dune Chanter: {with_chanter}, graveyard Forest: {with_graveyard_forest}"
        );
    }
}

/// "You may play Desert lands from your graveyard" covers a Forest with Dune
/// Chanter, and the land enters as a Desert.
#[test]
fn hazezon_plays_a_forest_from_the_graveyard_as_a_desert() {
    for with_chanter in [true, false] {
        let mut scenario = board();
        if with_chanter {
            add_dune_chanter(&mut scenario, P0);
        }
        scenario.add_real_card(P0, "Hazezon, Shaper of Sand", Zone::Battlefield, db());
        let forest = scenario.add_real_card(P0, "Forest", Zone::Graveyard, db());
        let mut runner = build_and_enter_main_phase(scenario);
        let card_id = runner.state().objects[&forest].card_id;

        let played = runner.act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        });

        if with_chanter {
            played.expect("the graveyard Forest is a Desert land");
            runner.advance_until_stack_empty();
            assert_zone(&runner, forest, Zone::Battlefield, "the played Forest");
            assert_eq!(token_controllers(&runner, "Sand Warrior"), vec![P0, P0]);
        } else {
            assert_invalid_action(
                played,
                "Card not found in hand, graveyard, exile, or library with play permission",
            );
            assert_zone(&runner, forest, Zone::Graveyard, "the refused Forest");
        }
    }
}

// ---------------------------------------------------------------------------
// The other three abilities
// ---------------------------------------------------------------------------

/// CR 701.17a + CR 701.17c: mills exactly two cards and gains 1 life for each
/// land card among them. The milled lands are Desert cards in the graveyard.
#[test]
fn mill_ability_gains_life_per_land_card_milled() {
    for (second, third, life_gained) in [
        ("Grizzly Bears", "Island", 1),
        ("Island", "Grizzly Bears", 2),
    ] {
        let mut scenario = board();
        let chanter = add_dune_chanter(&mut scenario, P0);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
        let second_card = scenario.add_real_card(P0, second, Zone::Library, db());
        let third_card = scenario.add_real_card(P0, third, Zone::Library, db());
        let mut runner = scenario.build();
        assert_eq!(library(&runner, P0), vec![forest, second_card, third_card]);
        assert_eq!(runner.life(P0), 20);

        activate_mill(&mut runner, chanter);

        assert!(is_tapped(&runner, chanter), "{{T}} was paid");
        assert_zone(&runner, forest, Zone::Graveyard, "the first milled card");
        assert_zone(&runner, second_card, Zone::Graveyard, "the second");
        assert_eq!(library(&runner, P0), vec![third_card], "exactly two milled");
        assert_eq!(runner.life(P0), 20 + life_gained);
        assert_subtypes(&runner, forest, DESERT_FOREST, "the milled Forest");
        let second_subtypes: &[&str] = if second == "Island" {
            &["Island", "Desert"]
        } else {
            &["Bear"]
        };
        assert_subtypes(&runner, second_card, second_subtypes, second);
    }
}

/// The mana types the engine offers for tapping `land`, with their actions.
fn mana_offers(runner: &GameRunner, land: ObjectId) -> Vec<(ManaType, GameAction)> {
    let (_, _, grouped) = legal_actions_full(runner.state());
    grouped
        .get(&land)
        .into_iter()
        .flatten()
        .filter_map(|action| match action {
            GameAction::TapLandForMana { selection, .. } => {
                Some((selection.mana_type, action.clone()))
            }
            _ => None,
        })
        .collect()
}

/// "Lands you control have '{T}: Add one mana of any color.'": your Forest can
/// make blue mana, the opponent's Forest only green.
#[test]
fn lands_you_control_tap_for_any_color() {
    let mut scenario = board();
    add_dune_chanter(&mut scenario, P0);
    let mine = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let theirs = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db());
    let mut runner = build_and_enter_main_phase(scenario);

    // The printed green ability and the granted one both offer green.
    let offers = mana_offers(&runner, mine);
    let colors: BTreeSet<ManaType> = offers.iter().map(|(mana_type, _)| *mana_type).collect();
    assert_eq!(
        colors,
        BTreeSet::from([
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ])
    );
    let (_, tap_for_blue) = offers
        .into_iter()
        .find(|(mana_type, _)| *mana_type == ManaType::Blue)
        .expect("your Forest must offer blue mana");
    runner
        .act(tap_for_blue)
        .expect("tapping your Forest for blue must be legal");
    assert!(is_tapped(&runner, mine));
    let pool = &player(&runner, P0).mana_pool;
    assert_eq!((pool.total(), pool.count_color(ManaType::Blue)), (1, 1));

    pass(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    let their_colors: Vec<ManaType> = mana_offers(&runner, theirs)
        .into_iter()
        .map(|(mana_type, _)| mana_type)
        .collect();
    assert_eq!(their_colors, vec![ManaType::Green]);
}

/// CR 702.17a + CR 702.9b: Dune Chanter's reach lets it block a flying creature.
/// A creature without reach is refused first, in the same combat.
#[test]
fn dune_chanter_blocks_a_flying_creature() {
    let mut scenario = board();
    let chanter = add_dune_chanter(&mut scenario, P0);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let drake = scenario.add_real_card(P1, "Wind Drake", Zone::Battlefield, db());
    let mut runner = build_with_active(scenario, P1);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(drake, AttackTarget::Player(P0))])
        .expect("Wind Drake attacks");
    pass_until(&mut runner, "the declaration of blockers", |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. })
    });

    assert_invalid_action(
        runner.declare_blockers(&[(bears, drake)]),
        &format!("{bears:?} cannot block {drake:?} (flying, no flying/reach)"),
    );
    runner
        .declare_blockers(&[(chanter, drake)])
        .expect("Dune Chanter has reach");
    let combat = runner.state().combat.as_ref().expect("combat is ongoing");
    assert_eq!(combat.blocker_to_attacker.get(&chanter), Some(&vec![drake]));
    assert_eq!(combat.blocker_to_attacker.get(&bears), None);
}

// ---------------------------------------------------------------------------
// Teferi, Mage of Zhalfir: "Creature cards you own that aren't on the
// battlefield have flash."
// ---------------------------------------------------------------------------

const NOT_IN_MAIN_PHASE: &str = "Sorcery-speed spells can only be cast during main phases";
const NOT_YOUR_TURN: &str = "Sorcery-speed spells can only be cast on the caster's own turn";

/// Issue #10242, CR 702.8a: the grant reaches a card you own in your library, so
/// Future Sight can cast it on the opponent's turn.
#[test]
fn teferi_gives_flash_to_your_card_on_top_of_your_library() {
    let future_sight_board = |with_teferi: bool, active| {
        let mut scenario = board();
        if with_teferi {
            add_teferi(&mut scenario);
        }
        scenario.add_real_card(P0, "Future Sight", Zone::Battlefield, db());
        let lands = [(); 2].map(|()| scenario.add_real_card(P0, "Forest", Zone::Battlefield, db()));
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
        (build_with_active(scenario, active), bears, lands)
    };

    let (mut runner, bears, lands) = future_sight_board(true, P1);
    pass(&mut runner);
    runner.cast(bears).commit();
    assert_zone(&runner, bears, Zone::Stack, "cast on P1's turn");
    assert!(lands.iter().all(|land| is_tapped(&runner, *land)));

    let (mut runner, bears, _) = future_sight_board(false, P1);
    pass(&mut runner);
    assert_cast_not_allowed(&mut runner, bears, NOT_YOUR_TURN);
    assert_zone(&runner, bears, Zone::Library, "refused without Teferi");

    // Positive control: without Teferi the same board casts it at sorcery speed.
    let (mut runner, bears, _) = future_sight_board(false, P0);
    runner.cast(bears).commit();
    assert_zone(&runner, bears, Zone::Stack, "cast on P0's turn");
}

/// CR 109.5: a card an opponent owns gets no flash, even when you may cast it
/// from that player's library (Xanathar, Guild Kingpin).
#[test]
fn teferi_gives_no_flash_to_an_opponents_library_card() {
    let mut scenario = board();
    scenario.at_phase(Phase::End);
    scenario.add_real_card(P0, "Xanathar, Guild Kingpin", Zone::Battlefield, db());
    add_teferi(&mut scenario);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    }
    let own_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    scenario.add_real_card(P0, "Island", Zone::Library, db());
    scenario.add_real_card(P0, "Island", Zone::Library, db());
    let their_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db());
    let mut runner = build_with_active(scenario, P1);

    runner.advance_to_upkeep();
    // P1 is the only legal target, so Xanathar's trigger raises no prompt.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    pass_until_priority_in(&mut runner, P0, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0);

    assert_cast_not_allowed(&mut runner, their_bears, NOT_IN_MAIN_PHASE);
    assert_zone(&runner, their_bears, Zone::Library, "refused in the upkeep");

    // Teferi does work in this upkeep, for P0's own card.
    runner.cast(own_bears).commit();
    runner.advance_until_stack_empty();
    assert_zone(&runner, own_bears, Zone::Battlefield, "P0's own card");

    // Xanathar's permission is live: the same card is castable at sorcery speed.
    pass_until_priority_in(&mut runner, P0, Phase::PreCombatMain);
    runner.cast(their_bears).commit();
    assert_zone(&runner, their_bears, Zone::Stack, "cast in the main phase");
}

/// CR 702.8a: the grant reaches a creature card you own in exile. Light Up the
/// Stage lets you play it, and with Teferi you can cast it in the end step.
#[test]
fn teferi_gives_flash_to_your_exiled_card() {
    let exiled_bears_board = |with_teferi: bool| {
        let mut scenario = board();
        scenario.at_phase(Phase::PostCombatMain);
        if with_teferi {
            add_teferi(&mut scenario);
        }
        for _ in 0..2 {
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
        }
        let stage = scenario.add_real_card(P0, "Light Up the Stage", Zone::Hand, db());
        add_mana(
            &mut scenario,
            P0,
            &[ManaType::Red, ManaType::Colorless, ManaType::Colorless],
        );
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
        scenario.add_real_card(P0, "Island", Zone::Library, db());
        let mut runner = scenario.build();
        runner.cast(stage).resolve();
        assert_zone(&runner, bears, Zone::Exile, "exiled by Light Up the Stage");
        (runner, bears)
    };

    let (mut runner, bears) = exiled_bears_board(true);
    pass_until_priority_in(&mut runner, P0, Phase::End);
    runner.cast(bears).commit();
    assert_zone(&runner, bears, Zone::Stack, "cast in the end step");

    let (mut runner, bears) = exiled_bears_board(false);
    pass_until_priority_in(&mut runner, P0, Phase::End);
    assert_cast_not_allowed(&mut runner, bears, NOT_IN_MAIN_PHASE);
    assert_zone(&runner, bears, Zone::Exile, "refused without Teferi");

    // Without Teferi the same permission works at sorcery speed.
    let (mut runner, bears) = exiled_bears_board(false);
    runner.cast(bears).commit();
    assert_zone(&runner, bears, Zone::Stack, "cast in the main phase");
}

/// CR 702.8a + CR 109.5: "you own" says whose card has flash, not who casts it.
/// In Two-Headed Giant your teammate's Hostage Taker exiles your creature, and
/// your teammate casts it in the end step. Teferi restricts only opponents.
#[test]
fn teferi_gives_flash_to_your_card_cast_by_your_teammate() {
    // CR 805.5: a team has priority together, so P1 acts after P0 passes.
    let give_p1_priority = |runner: &mut GameRunner| {
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        pass(runner);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        );
    };
    let taken_bears_board = |with_teferi: bool| {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PostCombatMain);
        if with_teferi {
            add_teferi(&mut scenario);
        }
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
        let taker = scenario.add_real_card(P1, "Hostage Taker", Zone::Hand, db());
        add_mana(
            &mut scenario,
            P1,
            &[
                ManaType::Blue,
                ManaType::Black,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        for _ in 0..2 {
            scenario.add_real_card(P1, "Forest", Zone::Battlefield, db());
        }
        let mut runner = scenario.build();
        give_p1_priority(&mut runner);
        runner.cast(taker).target_object(bears).resolve();
        assert_zone(&runner, taker, Zone::Battlefield, "Hostage Taker");
        assert_zone(&runner, bears, Zone::Exile, "taken by Hostage Taker");
        assert_eq!(runner.state().objects[&bears].owner, P0);
        (runner, bears)
    };

    let (mut runner, bears) = taken_bears_board(true);
    pass_until_priority_in(&mut runner, P0, Phase::End);
    give_p1_priority(&mut runner);
    runner.cast(bears).commit();
    assert_zone(&runner, bears, Zone::Stack, "cast by P1 in the end step");
    assert_eq!(runner.state().objects[&bears].controller, P1);

    let (mut runner, bears) = taken_bears_board(false);
    pass_until_priority_in(&mut runner, P0, Phase::End);
    give_p1_priority(&mut runner);
    assert_cast_not_allowed(&mut runner, bears, NOT_IN_MAIN_PHASE);
    assert_zone(&runner, bears, Zone::Exile, "refused without Teferi");
}

/// CR 109.5: a card an opponent owns in exile gets no flash, even when you may
/// cast it from there (Thief of Sanity).
#[test]
fn teferi_gives_no_flash_to_an_opponents_exiled_card() {
    let mut scenario = board();
    let thief = scenario.add_real_card(P0, "Thief of Sanity", Zone::Battlefield, db());
    add_teferi(&mut scenario);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db());
    scenario.add_real_card(P1, "Island", Zone::Library, db());
    scenario.add_real_card(P1, "Island", Zone::Library, db());
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(thief, AttackTarget::Player(P1))])
        .expect("Thief of Sanity attacks");
    pass_until(&mut runner, "Thief of Sanity's look", |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::DigChoice { player: P0, .. }
        )
    });
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("Grizzly Bears is a legal pick");
    pass_until_priority_in(&mut runner, P0, Phase::CombatDamage);
    assert_zone(&runner, bears, Zone::Exile, "the chosen card");
    assert_eq!(runner.state().objects[&bears].owner, P1);

    assert_cast_not_allowed(&mut runner, bears, NOT_IN_MAIN_PHASE);
    assert_zone(&runner, bears, Zone::Exile, "refused during combat");

    // The Thief's permission is live: the same card is castable at sorcery speed.
    pass_until_priority_in(&mut runner, P0, Phase::PostCombatMain);
    runner.cast(bears).commit();
    assert_zone(&runner, bears, Zone::Stack, "cast in the main phase");
}
