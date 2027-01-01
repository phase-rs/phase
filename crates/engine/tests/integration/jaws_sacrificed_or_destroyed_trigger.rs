//! Jaws, Relentless Predator (MTGJSON `AtomicCards.json`, verbatim):
//!
//! > Trample, haste
//! > Whenever Jaws deals combat damage to a player, create that many Blood
//! > tokens. (They're artifacts with "{1}, {T}, Discard a card, Sacrifice this
//! > token: Draw a card.")
//! > Whenever a noncreature artifact is sacrificed or destroyed, Jaws deals 1
//! > damage to each opponent.
//!
//! The third line names two trigger events (CR 603.1 + CR 603.2): a noncreature
//! artifact being sacrificed (CR 701.21a) and one being destroyed (CR 701.8a).
//! Sacrificing a permanent doesn't destroy it (CR 701.21a), so one event never
//! fires both. The parser used to keep only the sacrifice leg, so a destroyed
//! artifact dealt no damage.
//!
//! Every card is printed: Jaws, Shatter ("Destroy target artifact."), Mind
//! Stone (a noncreature artifact with a sacrifice cost), Ornithopter (an
//! artifact creature), Smuggler's Copter (a Vehicle), Grizzly Bears (its crew),
//! Liquimetal Coating (makes a land an artifact), Akroma's Vengeance (a wipe),
//! Viscera Seer and Kuldotha Forgemaster (sacrifice outlets), and Mycosynth Lattice, Karn, Silver Golem,
//! Grist, the Hunger Tide and Come Back Wrong (a destroyed creature that returns
//! as a noncreature artifact). The round-2 review tests add Camellia, the
//! Seedmiser, Gingerbrute and Death Pit Offering (two Foods sacrificed with
//! their observer), and Mazirek, Kraul Death Priest, Thraben Inspector (a Clue
//! token), Rest in Peace and Dauthi Voidwalker (a sacrifice payment that stops
//! at a replacement choice, also loaded from a save the released v0.147.1
//! engine wrote). The round-3 review tests add Swift Reconfiguration (makes
//! Jaws itself a noncreature artifact) and Krark-Clan Ironworks (an artifact
//! sacrifice outlet). The tests use public actions only (cast, activate, crew and
//! the payment's choices).

use engine::database::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, Effect};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, GameState, PayCostKind, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const JAWS: &str = "Trample, haste\nWhenever Jaws deals combat damage to a player, create that many Blood tokens. (They're artifacts with \"{1}, {T}, Discard a card, Sacrifice this token: Draw a card.\")\nWhenever a noncreature artifact is sacrificed or destroyed, Jaws deals 1 damage to each opponent.";
const SHATTER: &str = "Destroy target artifact.";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";
const ORNITHOPTER: &str = "Flying";
const SMUGGLERS_COPTER: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";
const LIQUIMETAL_COATING: &str =
    "{T}: Target permanent becomes an artifact in addition to its other types until end of turn.";
const AKROMAS_VENGEANCE: &str = "Destroy all artifacts, creatures, and enchantments.\nCycling {3} ({3}, Discard this card: Draw a card.)";
const VISCERA_SEER: &str = "Sacrifice a creature: Scry 1.";
const MYCOSYNTH_LATTICE: &str = "All permanents are artifacts in addition to their other types.\nAll cards that aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though it were mana of any color.";
const KARN_SILVER_GOLEM: &str = "Whenever Karn blocks or becomes blocked, it gets -4/+4 until end of turn.\n{1}: Target noncreature artifact becomes an artifact creature with power and toughness each equal to its mana value until end of turn.";
const GRIST: &str = "As long as Grist isn't on the battlefield, it's a 1/1 Insect creature in addition to its other types.\n+1: Create a 1/1 black and green Insect creature token, then mill a card. If an Insect card was milled this way, put a loyalty counter on Grist and repeat this process.\n\u{2212}2: You may sacrifice a creature. When you do, destroy target creature or planeswalker.\n\u{2212}5: Each opponent loses life equal to the number of creature cards in your graveyard.";
const COME_BACK_WRONG: &str = "Destroy target creature. If a creature card is put into a graveyard this way, return it to the battlefield under your control. Sacrifice it at the beginning of your next end step.";

fn mana(units: &[ManaType]) -> Vec<ManaUnit> {
    units
        .iter()
        .map(|unit| ManaUnit::new(*unit, ObjectId(0), false, vec![]))
        .collect()
}

/// P0's Jaws on the battlefield, Shatter in P0's hand and {1}{R} floating.
fn board() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Red, ManaType::Colorless]));
    let jaws = scenario
        .add_creature(P0, "Jaws, Relentless Predator", 5, 5)
        .as_legendary()
        .with_subtypes(vec!["Shark"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 3,
        })
        .from_oracle_text_with_keywords(&["Trample", "Haste"], JAWS)
        .id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter", true, SHATTER)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    (scenario, jaws, shatter)
}

fn mind_stone(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(player, "Mind Stone", MIND_STONE)
        .with_mana_cost(ManaCost::generic(2))
        .id()
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.life(player)
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

/// Where the game stopped: back at P0's priority with nothing left on the
/// stack, and nobody has lost.
fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the game is back at P0's priority: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack is empty");
}

/// CR 701.8a + CR 603.2: Shatter destroys P0's own Mind Stone, a noncreature
/// artifact. The destroy leg triggers and Jaws deals 1 damage to each opponent
/// (P1); P0, its controller, takes none.
#[test]
fn destroying_a_noncreature_artifact_deals_one_damage_to_each_opponent() {
    let (mut scenario, _jaws, shatter) = board();
    let stone = mind_stone(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(shatter).target_object(stone).resolve();

    assert_eq!(
        zone(&runner, stone),
        Zone::Graveyard,
        "Mind Stone destroyed"
    );
    assert_settled(&runner);
    assert_eq!(life(&runner, P1), 19, "Jaws dealt 1 damage to P1");
    assert_eq!(
        life(&runner, P0),
        20,
        "Jaws deals no damage to its controller"
    );
}

/// The subject is "a noncreature artifact", with no controller: an opponent's
/// destroyed Mind Stone triggers Jaws too.
#[test]
fn destroying_an_opponents_noncreature_artifact_also_triggers() {
    let (mut scenario, _jaws, shatter) = board();
    let stone = mind_stone(&mut scenario, P1);
    let mut runner = scenario.build();

    runner.cast(shatter).target_object(stone).resolve();

    assert_eq!(
        zone(&runner, stone),
        Zone::Graveyard,
        "Mind Stone destroyed"
    );
    assert_settled(&runner);
    assert_eq!(life(&runner, P1), 19, "Jaws dealt 1 damage to P1");
}

/// CR 701.21a + CR 603.2c: sacrificing Mind Stone to its own ability triggers
/// the sacrifice leg once. A sacrifice is not a destruction, so the destroy leg
/// does not also fire: P1 loses exactly 1 life. P0's library holds one card,
/// which Mind Stone draws, so the game goes on (CR 704.5b).
#[test]
fn sacrificing_a_noncreature_artifact_triggers_exactly_once() {
    let (mut scenario, _jaws, _shatter) = board();
    let stone = mind_stone(&mut scenario, P0);
    let card = scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();
    let draw_ability = runner.state().objects[&stone]
        .abilities
        .iter()
        .position(|ability| {
            matches!(ability.kind, AbilityKind::Activated)
                && matches!(*ability.effect, Effect::Draw { .. })
        })
        .expect("Mind Stone's sacrifice-to-draw ability");

    runner.activate(stone, draw_ability).resolve();

    assert_eq!(
        zone(&runner, stone),
        Zone::Graveyard,
        "Mind Stone sacrificed"
    );
    assert_eq!(zone(&runner, card), Zone::Hand, "Mind Stone drew the card");
    assert_settled(&runner);
    assert_eq!(life(&runner, P1), 19, "exactly one Jaws trigger");
}

/// "noncreature": destroying Ornithopter, an artifact creature, triggers
/// neither leg. Reach guard: Ornithopter is in the graveyard.
#[test]
fn destroying_an_artifact_creature_does_not_trigger() {
    let (mut scenario, _jaws, shatter) = board();
    let thopter = scenario
        .add_creature(P1, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_subtypes(vec!["Thopter"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER)
        .id();
    let mut runner = scenario.build();

    runner.cast(shatter).target_object(thopter).resolve();

    assert_eq!(
        zone(&runner, thopter),
        Zone::Graveyard,
        "Ornithopter destroyed"
    );
    assert_settled(&runner);
    assert_eq!(
        life(&runner, P1),
        20,
        "no Jaws trigger for an artifact creature"
    );
}

fn is_creature(runner: &GameRunner, object: ObjectId) -> bool {
    has_type(runner, object, CoreType::Creature)
}

fn has_type(runner: &GameRunner, object: ObjectId, core_type: CoreType) -> bool {
    runner.state().objects[&object]
        .card_types
        .core_types
        .contains(&core_type)
}

/// P0's Smuggler's Copter and Grizzly Bears.
fn copter_and_bears(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let copter = scenario
        .add_creature(P0, "Smuggler's Copter", 3, 3)
        .as_artifact()
        .with_subtypes(vec!["Vehicle"])
        .with_mana_cost(ManaCost::generic(2))
        .from_oracle_text(SMUGGLERS_COPTER)
        .id();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    (copter, bears)
}

/// CR 702.122a: crew the Copter with the Bears through the public crew prompt,
/// and resolve the crew ability.
fn crew(runner: &mut GameRunner, copter: ObjectId, bears: ObjectId) {
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![],
        })
        .expect("enter crew selection");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::CrewVehicle { player, vehicle_id, eligible_creatures, .. }
                if *player == P0 && *vehicle_id == copter && eligible_creatures.contains(&bears)
        ),
        "Copter's crew prompt offers the Bears: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![bears],
        })
        .expect("pay the crew cost");
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert!(
        is_creature(runner, copter),
        "the crewed Copter is a creature"
    );
}

/// CR 701.8a + CR 603.6c + CR 603.10a: a destroy trigger looks back in time. A
/// crewed Smuggler's Copter is an artifact creature on the battlefield
/// (CR 702.122a), so destroying it is not a noncreature artifact being
/// destroyed, even though the Vehicle card in the graveyard is a noncreature
/// artifact. Reach guards: the Copter was a creature when Shatter resolved and
/// is a noncreature artifact card in the graveyard.
#[test]
fn destroying_a_crewed_vehicle_reads_it_as_it_last_existed_on_the_battlefield() {
    let (mut scenario, _jaws, shatter) = board();
    let (copter, bears) = copter_and_bears(&mut scenario);
    let mut runner = scenario.build();
    crew(&mut runner, copter, bears);

    runner.cast(shatter).target_object(copter).resolve();

    assert_eq!(zone(&runner, copter), Zone::Graveyard, "Copter destroyed");
    assert_settled(&runner);
    assert!(
        !is_creature(&runner, copter),
        "a noncreature card in the graveyard"
    );
    assert_eq!(
        life(&runner, P1),
        20,
        "a creature was destroyed: no trigger"
    );
}

/// CR 603.10a: the other direction. Liquimetal Coating makes P1's Forest an
/// artifact until end of turn; Shatter destroys it. It was a noncreature
/// artifact on the battlefield, so Jaws triggers, although the Forest card in
/// the graveyard is no artifact.
#[test]
fn destroying_a_land_made_an_artifact_triggers() {
    let (mut scenario, _jaws, shatter) = board();
    let coating = scenario
        .add_artifact_from_oracle(P0, "Liquimetal Coating", LIQUIMETAL_COATING)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    let coat = runner.state().objects[&coating]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Liquimetal Coating's ability");

    runner
        .activate(coating, coat)
        .target_object(forest)
        .resolve();
    assert_settled(&runner);
    assert!(
        has_type(&runner, forest, CoreType::Artifact),
        "the Forest is an artifact"
    );
    runner.cast(shatter).target_object(forest).resolve();

    assert_eq!(zone(&runner, forest), Zone::Graveyard, "Forest destroyed");
    assert_settled(&runner);
    assert_eq!(life(&runner, P1), 19, "Jaws dealt 1 damage to P1");
}

/// Whether Jaws or the Mind Stone(s) leave the battlefield first: the order a
/// wipe or a sacrifice cost moves them in.
#[derive(Clone, Copy, Debug)]
enum WipeOrder {
    JawsFirst,
    StoneFirst,
}

/// CR 701.8a + CR 603.6c + CR 603.10a: a destroy trigger is a
/// leaves-the-battlefield ability, so it looks back in time. Akroma's
/// Vengeance destroys Jaws and P0's Mind Stone together; Jaws sees Mind Stone
/// destroyed and deals 1 damage to P1, whichever of the two moves first. Reach
/// guard: the ledger shows the departures in the order the test asked for.
fn wipe_jaws_and_mind_stone(order: WipeOrder) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::White,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let add_jaws = |scenario: &mut GameScenario| {
        scenario
            .add_creature(P0, "Jaws, Relentless Predator", 5, 5)
            .as_legendary()
            .with_subtypes(vec!["Shark"])
            .from_oracle_text_with_keywords(&["Trample", "Haste"], JAWS)
            .id()
    };
    let (jaws, stone) = match order {
        WipeOrder::JawsFirst => {
            let jaws = add_jaws(&mut scenario);
            (jaws, mind_stone(&mut scenario, P0))
        }
        WipeOrder::StoneFirst => {
            let stone = mind_stone(&mut scenario, P0);
            (add_jaws(&mut scenario), stone)
        }
    };
    let vengeance = scenario
        .add_spell_to_hand_from_oracle(P0, "Akroma's Vengeance", false, AKROMAS_VENGEANCE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::White],
            generic: 4,
        })
        .id();
    let mut runner = scenario.build();

    runner.cast(vengeance).resolve();

    assert_eq!(
        zone(&runner, jaws),
        Zone::Graveyard,
        "{order:?}: Jaws destroyed"
    );
    assert_eq!(
        zone(&runner, stone),
        Zone::Graveyard,
        "{order:?}: Mind Stone destroyed"
    );
    let departures: Vec<ObjectId> = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .filter(|row| row.from_zone == Some(Zone::Battlefield))
        .map(|row| row.object_id)
        .collect();
    let expected = match order {
        WipeOrder::JawsFirst => vec![jaws, stone],
        WipeOrder::StoneFirst => vec![stone, jaws],
    };
    assert_eq!(departures, expected, "{order:?}: departure order");
    assert_settled(&runner);
    assert_eq!(
        life(&runner, P1),
        19,
        "{order:?}: Jaws dealt 1 damage to P1"
    );
    assert_eq!(life(&runner, P0), 20, "{order:?}: P0 takes none");
}

#[test]
fn a_wipe_that_destroys_jaws_first_still_sees_mind_stone_destroyed() {
    wipe_jaws_and_mind_stone(WipeOrder::JawsFirst);
}

#[test]
fn a_wipe_that_destroys_mind_stone_first_still_triggers_the_departed_jaws() {
    wipe_jaws_and_mind_stone(WipeOrder::StoneFirst);
}

/// CR 701.21a + CR 603.10a: a sacrifice trigger looks back in time. A crewed
/// Smuggler's Copter is an artifact creature (CR 702.122a); sacrificing it to
/// Viscera Seer ("Sacrifice a creature: Scry 1.") is not a noncreature
/// artifact being sacrificed, even though the Vehicle card in the graveyard is
/// one. Reach guards: the Copter was a creature when sacrificed and is a
/// noncreature artifact card in the graveyard; the scry looked at P0's one
/// library card.
#[test]
fn sacrificing_a_crewed_vehicle_reads_it_as_it_last_existed_on_the_battlefield() {
    let (mut scenario, _jaws, _shatter) = board();
    let (copter, bears) = copter_and_bears(&mut scenario);
    let seer = scenario
        .add_creature(P0, "Viscera Seer", 1, 1)
        .with_subtypes(vec!["Vampire", "Wizard"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .from_oracle_text(VISCERA_SEER)
        .id();
    let card = scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();
    crew(&mut runner, copter, bears);
    let scry = runner.state().objects[&seer]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Viscera Seer's ability");

    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: scry,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Viscera Seer");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "Viscera Seer asks for the sacrifice: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![copter],
        })
        .expect("sacrifice the crewed Copter");
    let mut scried = Vec::new();
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ScryChoice { cards, .. } => {
                scried.extend(cards.iter().copied());
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("keep the card on top");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the top");
            }
            _ => break,
        }
    }
    assert_eq!(scried, vec![card], "scry 1 looked at P0's library card");

    assert_eq!(zone(&runner, copter), Zone::Graveyard, "Copter sacrificed");
    assert!(
        !is_creature(&runner, copter),
        "a noncreature card in the graveyard"
    );
    assert_settled(&runner);
    assert_eq!(
        life(&runner, P1),
        20,
        "a creature was sacrificed: no trigger"
    );
}

/// CR 400.7 + CR 603.10a: the destroy trigger reads the object that was
/// destroyed, not the new object it became. P0 casts Mycosynth Lattice, which
/// makes Grist an
/// artifact; Karn, Silver Golem makes it an artifact creature; Come Back Wrong
/// destroys it and, since Grist is a creature card in the graveyard, returns
/// it, now a noncreature artifact (a planeswalker). An artifact creature was
/// destroyed, so Jaws deals no damage. Reach guards: Grist left the
/// battlefield as a creature and is back as a noncreature artifact.
#[test]
fn a_destroyed_creature_that_returns_as_a_noncreature_artifact_does_not_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario
        .add_creature(P0, "Jaws, Relentless Predator", 5, 5)
        .as_legendary()
        .with_subtypes(vec!["Shark"])
        .from_oracle_text_with_keywords(&["Trample", "Haste"], JAWS);
    let lattice = scenario
        .add_artifact_to_hand_from_oracle(P0, "Mycosynth Lattice", MYCOSYNTH_LATTICE)
        .with_mana_cost(ManaCost::generic(6))
        .id();
    let karn = scenario
        .add_creature(P0, "Karn, Silver Golem", 4, 4)
        .as_artifact_creature()
        .as_legendary()
        .with_subtypes(vec!["Golem"])
        .with_mana_cost(ManaCost::generic(5))
        .from_oracle_text(KARN_SILVER_GOLEM)
        .id();
    let grist = scenario
        .add_planeswalker_from_oracle(P0, "Grist, the Hunger Tide", "Grist", 3, GRIST)
        .as_planeswalker_with_loyalty("Grist", 3)
        .as_legendary()
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let come_back_wrong = scenario
        .add_spell_to_hand_from_oracle(P0, "Come Back Wrong", false, COME_BACK_WRONG)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        })
        .id();
    let mut runner = scenario.build();
    runner.cast(lattice).resolve();
    assert_settled(&runner);
    assert!(
        has_type(&runner, grist, CoreType::Artifact),
        "Lattice: Grist is an artifact"
    );
    assert!(
        !is_creature(&runner, grist),
        "Grist on the battlefield is no creature"
    );
    let animate = runner.state().objects[&karn]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Karn's ability");

    runner
        .activate(karn, animate)
        .target_object(grist)
        .resolve();
    assert_settled(&runner);
    // Karn's target is "noncreature artifact": Grist was one under Lattice.
    assert!(
        is_creature(&runner, grist) && has_type(&runner, grist, CoreType::Artifact),
        "Karn made Grist an artifact creature"
    );

    runner.cast(come_back_wrong).target_object(grist).resolve();

    let destroyed = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .find(|row| row.object_id == grist && row.from_zone == Some(Zone::Battlefield))
        .expect("Grist left the battlefield");
    assert_eq!(destroyed.to_zone, Zone::Graveyard, "Grist was destroyed");
    assert!(
        destroyed.core_types.contains(&CoreType::Creature)
            && destroyed.core_types.contains(&CoreType::Artifact),
        "Grist was an artifact creature when destroyed: {:?}",
        destroyed.core_types
    );
    assert_eq!(
        zone(&runner, grist),
        Zone::Battlefield,
        "Come Back Wrong returned Grist"
    );
    assert_eq!(runner.state().objects[&grist].controller, P0);
    assert!(
        has_type(&runner, grist, CoreType::Artifact),
        "the returned Grist is an artifact"
    );
    assert!(
        !is_creature(&runner, grist),
        "the returned Grist is no creature"
    );
    assert_settled(&runner);
    assert_eq!(
        life(&runner, P1),
        20,
        "an artifact creature was destroyed: no trigger"
    );
}

const KULDOTHA_FORGEMASTER: &str = "{T}, Sacrifice three artifacts: Search your library for an artifact card, put it onto the battlefield, then shuffle.";

/// CR 701.21a + CR 603.10a: a sacrifice trigger looks back in time, so Jaws
/// sacrificed in the same cost payment as two noncreature artifacts sees both.
/// P0 casts Mycosynth Lattice, which makes Jaws an artifact, then pays Kuldotha
/// Forgemaster's "Sacrifice three artifacts" with Jaws and two Mind Stones.
/// Jaws deals 1 damage to P1 for each Mind Stone, whichever moves first.
/// Reach guard: the ledger shows the departures in the order the test chose.
fn sacrifice_jaws_with_two_mind_stones(order: WipeOrder) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless; 6]));
    let jaws = scenario
        .add_creature(P0, "Jaws, Relentless Predator", 5, 5)
        .as_legendary()
        .with_subtypes(vec!["Shark"])
        .from_oracle_text_with_keywords(&["Trample", "Haste"], JAWS)
        .id();
    let first_stone = mind_stone(&mut scenario, P0);
    let second_stone = mind_stone(&mut scenario, P0);
    let forgemaster = scenario
        .add_creature(P0, "Kuldotha Forgemaster", 3, 5)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .with_mana_cost(ManaCost::generic(5))
        .from_oracle_text(KULDOTHA_FORGEMASTER)
        .id();
    let lattice = scenario
        .add_artifact_to_hand_from_oracle(P0, "Mycosynth Lattice", MYCOSYNTH_LATTICE)
        .with_mana_cost(ManaCost::generic(6))
        .id();
    let mut runner = scenario.build();
    runner.cast(lattice).resolve();
    assert_settled(&runner);
    assert!(
        has_type(&runner, jaws, CoreType::Artifact),
        "Lattice: Jaws is an artifact"
    );
    let search = runner.state().objects[&forgemaster]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Kuldotha Forgemaster's ability");

    runner
        .act(GameAction::ActivateAbility {
            source_id: forgemaster,
            ability_index: search,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Kuldotha Forgemaster");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "{order:?}: Forgemaster asks for the sacrifice: {:?}",
        runner.state().waiting_for
    );
    let chosen = match order {
        WipeOrder::JawsFirst => vec![jaws, first_stone, second_stone],
        WipeOrder::StoneFirst => vec![first_stone, second_stone, jaws],
    };
    runner
        .act(GameAction::SelectCards {
            cards: chosen.clone(),
        })
        .expect("sacrifice Jaws and both Mind Stones");
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the top");
            }
            _ => break,
        }
    }

    let departures: Vec<ObjectId> = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .filter(|row| row.from_zone == Some(Zone::Battlefield))
        .map(|row| row.object_id)
        .collect();
    assert_eq!(departures, chosen, "{order:?}: departure order");
    for object in [jaws, first_stone, second_stone] {
        assert_eq!(
            zone(&runner, object),
            Zone::Graveyard,
            "{order:?}: sacrificed"
        );
    }
    assert_settled(&runner);
    assert_eq!(
        life(&runner, P1),
        18,
        "{order:?}: one Jaws trigger per Mind Stone"
    );
    assert_eq!(life(&runner, P0), 20, "{order:?}: P0 takes none");
}

#[test]
fn jaws_sacrificed_first_with_two_mind_stones_sees_both() {
    sacrifice_jaws_with_two_mind_stones(WipeOrder::JawsFirst);
}

#[test]
fn jaws_sacrificed_last_with_two_mind_stones_sees_both() {
    sacrifice_jaws_with_two_mind_stones(WipeOrder::StoneFirst);
}

const DEATH_PIT_OFFERING: &str =
    "When this enchantment enters, sacrifice all creatures you control.\nCreatures you control get +2/+2.";

/// Whether Camellia, the Seedmiser or the two Gingerbrutes leave the
/// battlefield first when Death Pit Offering sacrifices them together.
#[derive(Clone, Copy, Debug)]
enum CamelliaOrder {
    CamelliaFirst,
    CamelliaLast,
}

/// CR 701.21a + CR 603.10a + CR 603.2c: Camellia, the Seedmiser ("Whenever
/// you sacrifice one or more Foods, create a 1/1 green Squirrel creature
/// token.") sacrificed by Death Pit Offering together with two Gingerbrutes
/// (Artifact Creature — Food Golem) sees the one sacrifice event, which
/// includes two Foods, and triggers once: one Squirrel, whichever of them
/// moves first. Reach guards: the ledger shows the departure order the test
/// chose, and all three are in the graveyard.
fn sacrifice_camellia_with_two_gingerbrutes(order: CamelliaOrder) {
    let db = CardDatabase::from_integration_fixture().expect("integration card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let add_gingerbrutes = |scenario: &mut GameScenario| {
        [
            scenario.add_real_card(P0, "Gingerbrute", Zone::Battlefield, &db),
            scenario.add_real_card(P0, "Gingerbrute", Zone::Battlefield, &db),
        ]
    };
    let (camellia, foods) = match order {
        CamelliaOrder::CamelliaFirst => {
            let camellia =
                scenario.add_real_card(P0, "Camellia, the Seedmiser", Zone::Battlefield, &db);
            (camellia, add_gingerbrutes(&mut scenario))
        }
        CamelliaOrder::CamelliaLast => {
            let foods = add_gingerbrutes(&mut scenario);
            (
                scenario.add_real_card(P0, "Camellia, the Seedmiser", Zone::Battlefield, &db),
                foods,
            )
        }
    };
    let offering = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Death Pit Offering", DEATH_PIT_OFFERING)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 2,
        })
        .id();
    let mut runner = scenario.build();

    runner.cast(offering).resolve();
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the top");
            }
            _ => break,
        }
    }

    let departures: Vec<ObjectId> = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .filter(|row| row.from_zone == Some(Zone::Battlefield))
        .map(|row| row.object_id)
        .collect();
    let expected = match order {
        CamelliaOrder::CamelliaFirst => vec![camellia, foods[0], foods[1]],
        CamelliaOrder::CamelliaLast => vec![foods[0], foods[1], camellia],
    };
    assert_eq!(departures, expected, "{order:?}: departure order");
    for object in [camellia, foods[0], foods[1]] {
        assert_eq!(
            zone(&runner, object),
            Zone::Graveyard,
            "{order:?}: sacrificed"
        );
    }
    assert_settled(&runner);
    let squirrels = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| runner.state().objects[id].name == "Squirrel Token")
        .count();
    assert_eq!(squirrels, 1, "{order:?}: one sacrifice event, one Squirrel");
}

#[test]
fn camellia_sacrificed_first_with_two_foods_creates_one_squirrel() {
    sacrifice_camellia_with_two_gingerbrutes(CamelliaOrder::CamelliaFirst);
}

#[test]
fn camellia_sacrificed_last_with_two_foods_creates_one_squirrel() {
    sacrifice_camellia_with_two_gingerbrutes(CamelliaOrder::CamelliaLast);
}

/// The F2 payment (round-2 review): P0 controls Mycosynth Lattice, Mind Stone,
/// Mazirek, Kraul Death Priest ("Whenever a player sacrifices another
/// permanent, put a +1/+1 counter on each creature you control.") and Kuldotha
/// Forgemaster, and casts Thraben Inspector, whose trigger investigates (a Clue
/// token). P1 controls Rest in Peace and Dauthi Voidwalker. P0 pays
/// Forgemaster's "Sacrifice three artifacts" with the Clue, then Mind Stone,
/// then Mazirek. Only Rest in Peace applies to the Clue, a token; both apply to
/// Mind Stone, so the payment stops at P0's replacement choice. This is the
/// board the released v0.147.1 save below was taken on.
fn mazirek_payment_at_mind_stone_choice() -> (GameRunner, ObjectId) {
    let db = CardDatabase::from_integration_fixture().expect("integration card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::White]));
    scenario.add_real_card(P0, "Mycosynth Lattice", Zone::Battlefield, &db);
    let mind_stone = scenario.add_real_card(P0, "Mind Stone", Zone::Battlefield, &db);
    let mazirek = scenario.add_real_card(P0, "Mazirek, Kraul Death Priest", Zone::Battlefield, &db);
    let forgemaster = scenario
        .add_creature(P0, "Kuldotha Forgemaster", 3, 5)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .with_mana_cost(ManaCost::generic(5))
        .from_oracle_text(KULDOTHA_FORGEMASTER)
        .id();
    let inspector = scenario.add_real_card(P0, "Thraben Inspector", Zone::Hand, &db);
    scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, &db);
    scenario.add_real_card(P1, "Dauthi Voidwalker", Zone::Battlefield, &db);
    let mut runner = scenario.build();

    runner.cast(inspector).resolve();
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the top");
            }
            _ => break,
        }
    }
    assert_settled(&runner);
    let clue = named(runner.state(), "Clue Token");
    assert!(
        runner.state().objects[&clue].is_token,
        "the Clue is a token"
    );
    let search = runner.state().objects[&forgemaster]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Kuldotha Forgemaster's ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: forgemaster,
            ability_index: search,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Kuldotha Forgemaster");
    runner
        .act(GameAction::SelectCards {
            cards: vec![clue, mind_stone, mazirek],
        })
        .expect("sacrifice the Clue, Mind Stone and Mazirek");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P0
        ),
        "the payment stops at P0's choice for Mind Stone: {:?}",
        runner.state().waiting_for
    );
    (runner, forgemaster)
}

/// The one object named `name`.
fn named(state: &GameState, name: &str) -> ObjectId {
    let mut ids = state
        .objects
        .iter()
        .filter(|(_, object)| object.name == name)
        .map(|(id, _)| *id);
    let id = ids.next().unwrap_or_else(|| panic!("no {name}"));
    assert!(ids.next().is_none(), "one {name}");
    id
}

/// Answer each replacement choice (Rest in Peace's, the first offered) and
/// resolve the stack, then return the +1/+1 counters on Kuldotha Forgemaster:
/// one per resolved Mazirek trigger.
fn finish_payment_and_count_mazirek_triggers(
    runner: &mut GameRunner,
    forgemaster: ObjectId,
) -> u32 {
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("choose a replacement");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order the triggers");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the top");
            }
            _ => break,
        }
    }
    assert_settled(runner);
    // CR 111.7 + CR 704.5d: the exiled Clue token ceased to exist.
    assert!(
        runner
            .state()
            .battlefield
            .iter()
            .all(|id| runner.state().objects[id].name != "Clue Token"),
        "the Clue was sacrificed"
    );
    for name in ["Mind Stone", "Mazirek, Kraul Death Priest"] {
        let object = named(runner.state(), name);
        assert_eq!(zone(runner, object), Zone::Exile, "{name} was sacrificed");
    }
    runner.state().objects[&forgemaster]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// CR 701.21a + CR 603.10a: Mazirek, sacrificed last in the payment, looks
/// back and sees the Clue and Mind Stone sacrificed: two triggers, two +1/+1
/// counters on Kuldotha Forgemaster. The game is played on this engine only;
/// the paired restore test below starts from the released save of the same
/// board.
#[test]
fn mazirek_sacrificed_after_a_clue_and_a_mind_stone_triggers_twice() {
    let (mut runner, forgemaster) = mazirek_payment_at_mind_stone_choice();
    assert_eq!(
        finish_payment_and_count_mazirek_triggers(&mut runner, forgemaster),
        2,
        "one Mazirek trigger per other permanent sacrificed"
    );
}

const RELEASED_MAZIREK_PAYMENT_AT_MIND_STONE_CHOICE: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_147_1/mazirek_forgemaster_payment_at_mind_stone_choice.json.gz"
);

/// F2 (round 2). CR 400.7 + CR 603.10a: the released v0.147.1 engine saved the
/// payment above at P0's choice for Mind Stone. The Clue's sacrifice report,
/// kept for the resume, carries no `incarnation`: the writer had no such field.
/// Restored through the card-database rehydrating path, the report is stamped
/// from the Clue's departure, so Mazirek still sees the Clue: two triggers,
/// as in the game played on this engine.
#[test]
fn released_v0_147_1_save_paused_at_mind_stone_resumes_with_two_mazirek_triggers() {
    let save: serde_json::Value = serde_json::from_reader(flate2::read::GzDecoder::new(
        RELEASED_MAZIREK_PAYMENT_AT_MIND_STONE_CHOICE,
    ))
    .expect("decode the released save");
    let deferred =
        &save["state"]["pending_cost_move_resume"]["SacrificeForCost"]["deferred_cost_events"];
    let clue_reports: Vec<&serde_json::Value> = deferred
        .as_array()
        .expect("the payment keeps its reported events")
        .iter()
        .filter(|event| event["type"] == "PermanentSacrificed")
        .collect();
    assert_eq!(
        clue_reports.len(),
        1,
        "reach: the Clue's report is kept: {deferred}"
    );
    assert!(
        clue_reports[0]["data"].get("incarnation").is_none(),
        "reach: the released writer stores no incarnation: {}",
        clue_reports[0]
    );

    let db = CardDatabase::from_integration_fixture().expect("integration card db");
    let restored = serde_json::from_reader::<_, PersistedGameState>(flate2::read::GzDecoder::new(
        RELEASED_MAZIREK_PAYMENT_AT_MIND_STONE_CHOICE,
    ))
    .expect("decode the released save")
    .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
    .and_then(|prepared| {
        prepared.finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
    })
    .expect("the save restores");
    assert!(
        matches!(
            restored.waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P0
        ),
        "reach: restored at P0's choice for Mind Stone: {:?}",
        restored.waiting_for
    );
    let forgemaster = named(&restored, "Kuldotha Forgemaster");
    let mut runner = GameRunner::from_state(restored);
    assert_eq!(
        finish_payment_and_count_mazirek_triggers(&mut runner, forgemaster),
        2,
        "the resumed payment gives Mazirek both triggers"
    );
}

/// How Jaws, made a noncreature artifact by Swift Reconfiguration, leaves
/// the battlefield.
#[derive(Clone, Copy, Debug)]
enum OwnDeparture {
    /// Shatter destroys it.
    Destroyed,
    /// Krark-Clan Ironworks ("Sacrifice an artifact: Add {C}{C}.") sacrifices
    /// it.
    Sacrificed,
}

/// CR 701.8a + CR 701.21a + CR 603.10a: Swift Reconfiguration ("Enchanted
/// permanent is a Vehicle artifact with crew 5 and it loses all other card
/// types.") makes Jaws a noncreature artifact. When Jaws itself is destroyed
/// or sacrificed, its own trigger looks back in time and sees a noncreature
/// artifact leave, so Jaws deals 1 damage to P1, exactly once. Reach guards:
/// Jaws was a noncreature artifact when it left (the ledger's departure
/// context), and it is in the graveyard.
fn jaws_leaves_as_a_noncreature_artifact(departure: OwnDeparture) {
    let db = CardDatabase::from_integration_fixture().expect("integration card db");
    let (mut scenario, jaws, shatter) = board();
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::White, ManaType::Red, ManaType::Colorless]),
    );
    let swift = scenario.add_real_card(P0, "Swift Reconfiguration", Zone::Hand, &db);
    let ironworks = match departure {
        OwnDeparture::Destroyed => None,
        OwnDeparture::Sacrificed => {
            Some(scenario.add_real_card(P0, "Krark-Clan Ironworks", Zone::Battlefield, &db))
        }
    };
    let mut runner = scenario.build();

    runner.cast(swift).target_object(jaws).resolve();
    assert_settled(&runner);
    assert!(
        has_type(&runner, jaws, CoreType::Artifact) && !is_creature(&runner, jaws),
        "{departure:?}: Jaws is a noncreature artifact"
    );

    match ironworks {
        None => {
            runner.cast(shatter).target_object(jaws).resolve();
        }
        Some(ironworks) => {
            let sacrifice = runner.state().objects[&ironworks]
                .abilities
                .iter()
                .position(|ability| matches!(ability.kind, AbilityKind::Activated))
                .expect("Krark-Clan Ironworks' ability");
            runner
                .act(GameAction::ActivateAbility {
                    source_id: ironworks,
                    ability_index: sacrifice,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("activate Krark-Clan Ironworks");
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::PayCost {
                        kind: PayCostKind::Sacrifice,
                        ..
                    }
                ),
                "Krark-Clan Ironworks asks for the sacrifice: {:?}",
                runner.state().waiting_for
            );
            runner
                .act(GameAction::SelectCards { cards: vec![jaws] })
                .expect("sacrifice Jaws");
            for _ in 0..6 {
                match runner.state().waiting_for.clone() {
                    WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                        runner
                            .act(GameAction::PassPriority)
                            .expect("resolve the top");
                    }
                    _ => break,
                }
            }
        }
    }

    assert_eq!(
        zone(&runner, jaws),
        Zone::Graveyard,
        "{departure:?}: Jaws left the battlefield"
    );
    let left_as = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .find(|row| row.object_id == jaws && row.from_zone == Some(Zone::Battlefield))
        .expect("Jaws' departure row");
    assert!(
        left_as.core_types.contains(&CoreType::Artifact)
            && !left_as.core_types.contains(&CoreType::Creature),
        "{departure:?}: Jaws left as a noncreature artifact: {:?}",
        left_as.core_types
    );
    assert_settled(&runner);
    assert_eq!(
        life(&runner, P1),
        19,
        "{departure:?}: exactly one Jaws trigger"
    );
    assert_eq!(life(&runner, P0), 20, "{departure:?}: P0 takes none");
}

#[test]
fn jaws_destroyed_as_a_noncreature_artifact_sees_its_own_destruction() {
    jaws_leaves_as_a_noncreature_artifact(OwnDeparture::Destroyed);
}

#[test]
fn jaws_sacrificed_as_a_noncreature_artifact_sees_its_own_sacrifice_once() {
    jaws_leaves_as_a_noncreature_artifact(OwnDeparture::Sacrificed);
}

/// CR 701.8a + CR 603.10a + CR 603.2c: Akroma's Vengeance destroys Jaws, made
/// a noncreature artifact by Swift Reconfiguration, together with Mind Stone.
/// Jaws sees two noncreature artifacts destroyed, itself and Mind Stone, and
/// each triggers once: P1 goes to 18. A wipe's destroy reports are collected
/// after its moves, so Jaws reads its own departure from the ledger. Reach
/// guards: Jaws left as a noncreature artifact, and both are in the graveyard.
#[test]
fn a_wipe_that_destroys_a_noncreature_jaws_and_mind_stone_triggers_for_both() {
    let db = CardDatabase::from_integration_fixture().expect("integration card db");
    let (mut scenario, jaws, _shatter) = board();
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::White,
            ManaType::White,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let stone = mind_stone(&mut scenario, P0);
    let swift = scenario.add_real_card(P0, "Swift Reconfiguration", Zone::Hand, &db);
    let vengeance = scenario
        .add_spell_to_hand_from_oracle(P0, "Akroma's Vengeance", false, AKROMAS_VENGEANCE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::White],
            generic: 4,
        })
        .id();
    let mut runner = scenario.build();

    runner.cast(swift).target_object(jaws).resolve();
    assert_settled(&runner);
    runner.cast(vengeance).resolve();

    for object in [jaws, stone] {
        assert_eq!(zone(&runner, object), Zone::Graveyard, "destroyed");
    }
    let left_as = runner
        .state()
        .zone_changes_this_turn
        .iter()
        .find(|row| row.object_id == jaws && row.from_zone == Some(Zone::Battlefield))
        .expect("Jaws' departure row");
    assert!(
        left_as.core_types.contains(&CoreType::Artifact)
            && !left_as.core_types.contains(&CoreType::Creature),
        "Jaws left as a noncreature artifact: {:?}",
        left_as.core_types
    );
    assert_settled(&runner);
    assert_eq!(life(&runner, P1), 18, "one Jaws trigger for each artifact");
    assert_eq!(life(&runner, P0), 20, "P0 takes none");
}
