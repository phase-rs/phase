//! CR 205.3: subtype lists read whole where this PR's class reaches them.
//! Mary Read and Anne Bonny's discard trigger ("an Island, Pirate, or Vehicle
//! card") and Unagi's Spray's condition ("If you control a Fish, Octopus,
//! Otter, Seal, Serpent, or Whale").
//!
//! A static's subject is read word by word too: "Each Vehicle" (Depala, Pilot
//! Exemplar), "Eldrazi Spawn" (Broodwarden), "Historic" (On the Shoulders of
//! Giants) and "Each Skeleton" (Skeletal Swarming).

use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{TargetFilter, TypeFilter};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::CastPaymentMode;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const MARY_READ: &str = "Haste\n{T}: Draw a card, then discard a card.\nWhenever you discard an Island, Pirate, or Vehicle card, create a tapped Treasure token.";

/// Every `TypeFilter` leg of a filter tree, flattened.
fn legs(filter: &TargetFilter) -> Vec<TypeFilter> {
    match filter {
        TargetFilter::Typed(tf) => tf.type_filters.clone(),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().flat_map(legs).collect()
        }
        _ => Vec::new(),
    }
}

fn treasures(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Treasure Token")
        .collect()
}

/// Mary Read activates, draws, and discards `discarded` (a card put in hand
/// with `subtypes` / as a land). Returns the Treasures created.
fn mary_discards(subtypes: Vec<&'static str>, land: bool) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Drawn Card"]);
    let mary = scenario
        .add_creature_from_oracle(P0, "Mary Read and Anne Bonny", 3, 3, MARY_READ)
        .id();
    let discarded = if land {
        scenario
            .add_land_to_hand(P0, "Island Card")
            .with_subtypes(subtypes)
            .id()
    } else {
        scenario
            .add_creature_to_hand(P0, "Discarded Card", 2, 2)
            .with_subtypes(subtypes)
            .id()
    };
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: mary,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate");
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DiscardChoice { .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![discarded],
                    })
                    .expect("discard");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            _ => break,
        }
    }
    assert_eq!(
        runner.state().objects[&discarded].zone,
        Zone::Graveyard,
        "reach guard: the chosen card was discarded"
    );
    let made = treasures(&runner);
    (runner, made)
}

/// The parsed trigger names every leg of the list, and only those.
#[test]
fn mary_read_discard_filter_holds_the_whole_list() {
    let mut scenario = GameScenario::new();
    let mary = scenario
        .add_creature_from_oracle(P0, "Mary Read and Anne Bonny", 3, 3, MARY_READ)
        .id();
    let runner = scenario.build();
    let filter = runner.state().objects[&mary]
        .trigger_definitions
        .iter_unchecked()
        .find_map(|entry| entry.definition().valid_card.clone())
        .expect("the discard trigger has a card filter");
    let mut subtypes: Vec<String> = legs(&filter)
        .into_iter()
        .filter_map(|leg| match leg {
            TypeFilter::Subtype(name) => Some(name),
            _ => None,
        })
        .collect();
    subtypes.sort();
    assert_eq!(subtypes, ["Island", "Pirate", "Vehicle"], "{filter:?}");
}

/// CR 701.9 + CR 111.10a: discarding a listed card creates a TAPPED Treasure;
/// an unlisted card creates nothing.
#[test]
fn mary_read_makes_a_tapped_treasure_only_for_listed_cards() {
    for (label, subtypes, land, expected) in [
        ("Pirate", vec!["Pirate"], false, 1),
        ("Island", vec!["Island"], true, 1),
        ("Bear", vec!["Bear"], false, 0),
    ] {
        let (runner, made) = mary_discards(subtypes, land);
        assert_eq!(made.len(), expected, "{label}");
        for treasure in made {
            assert!(
                runner.state().objects[&treasure].tapped,
                "{label}: the Treasure enters tapped"
            );
        }
    }
}

const UNAGIS_SPRAY: &str = "Target creature gets -4/-0 until end of turn. If you control a Fish, Octopus, Otter, Seal, Serpent, or Whale, draw a card.";

fn spray_draws(controlled: Option<&'static str>) -> usize {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Drawn Card"]);
    let victim = scenario
        .add_creature(engine::game::scenario::P1, "Victim", 4, 4)
        .id();
    if let Some(subtype) = controlled {
        scenario
            .add_creature(P0, "Sea Creature", 1, 1)
            .with_subtypes(vec![subtype]);
    }
    let spray = scenario
        .add_spell_to_hand_from_oracle(P0, "Unagi's Spray", true, UNAGIS_SPRAY)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let library = runner.state().players[0].library.len();
    runner.cast(spray).target_object(victim).resolve();
    library - runner.state().players[0].library.len()
}

/// CR 205.3m + CR 608.2c: any listed subtype satisfies the condition; an
/// unlisted one doesn't.
#[test]
fn unagis_spray_draws_for_any_listed_subtype() {
    assert_eq!(spray_draws(Some("Otter")), 1, "Otter");
    assert_eq!(spray_draws(Some("Whale")), 1, "Whale (the last leg)");
    assert_eq!(spray_draws(Some("Fish")), 1, "Fish (the first leg)");
    assert_eq!(spray_draws(Some("Bear")), 0, "Bear");
    assert_eq!(spray_draws(None), 0, "nothing");
}

/// The parsed card carries no gap, and its condition names all six legs.
#[test]
fn unagis_spray_condition_holds_the_whole_list() {
    let mut scenario = GameScenario::new();
    let spray = scenario
        .add_spell_to_hand_from_oracle(P0, "Unagi's Spray", true, UNAGIS_SPRAY)
        .id();
    let runner = scenario.build();
    let debug = format!("{:?}", runner.state().objects[&spray].abilities);
    assert!(!debug.contains("Unimplemented"), "{debug}");
    for subtype in ["Fish", "Octopus", "Otter", "Seal", "Serpent", "Whale"] {
        assert!(
            debug.contains(&format!("\"{subtype}\"")),
            "{subtype}: {debug}"
        );
    }
}

const RAKDOS_THE_SHOWSTOPPER: &str = "Flying, trample\nWhen Rakdos enters, flip a coin for each creature that isn't a Demon, Devil, or Imp. Destroy each creature whose coin comes up tails.";

/// CR 705.1: Rakdos, the Showstopper's per-creature coin flip isn't modelled,
/// and the destroy clause used to drop "whose coin comes up tails" and destroy
/// EVERY creature. The clause now fails closed: the trigger carries the gap,
/// and Rakdos entering destroys nothing.
#[test]
fn rakdos_the_showstopper_fails_closed_instead_of_destroying_everything() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let theirs = scenario
        .add_creature(engine::game::scenario::P1, "Their Bear", 2, 2)
        .id();
    let rakdos = scenario
        .add_creature_to_hand(P0, "Rakdos, the Showstopper", 6, 6)
        .with_subtypes(vec!["Demon"])
        .from_oracle_text_with_keywords(&["Flying", "Trample"], RAKDOS_THE_SHOWSTOPPER)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let debug = format!(
        "{:?}",
        runner.state().objects[&rakdos]
            .trigger_definitions
            .iter_unchecked()
            .map(|entry| entry.definition().execute.clone())
            .collect::<Vec<_>>()
    );
    assert!(debug.contains("per_object_coin_flip_outcome"), "{debug}");
    runner.cast(rakdos).resolve();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            _ => break,
        }
    }
    assert_eq!(
        runner.state().objects[&rakdos].zone,
        Zone::Battlefield,
        "reach guard"
    );
    assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&theirs].zone, Zone::Battlefield);
}

/// Recompute the layers and read an object's power and toughness.
fn effective_pt(runner: &mut GameRunner, id: ObjectId) -> (i32, i32) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside).expect("power"),
        object.toughness(Reader::Outside).expect("toughness"),
    )
}

/// Recompute the layers and ask whether an object has a keyword.
fn has_keyword(runner: &mut GameRunner, id: ObjectId, keyword: Keyword) -> bool {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    runner.state().objects[&id].has_keyword(&keyword)
}

const DEPALA: &str = "Other Dwarves you control get +1/+1.\nEach Vehicle you control gets +1/+1 as long as it's a creature.\nWhenever Depala becomes tapped, you may pay {X}. If you do, reveal the top X cards of your library, put all Dwarf and Vehicle cards from among them into your hand, then put the rest on the bottom of your library in a random order.";
const SMUGGLERS_COPTER: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";

/// CR 109.2 + CR 611.3a: Depala, Pilot Exemplar's "Each Vehicle you control"
/// covers her controller's Vehicles, and "as long as it's a creature" is asked of
/// each of them at any given moment.
#[test]
fn depala_boosts_her_crewed_vehicle_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Depala, Pilot Exemplar", 3, 3)
        .as_legendary()
        .with_subtypes(vec!["Dwarf", "Pilot"])
        .from_oracle_text(DEPALA);
    let [crewed, uncrewed] = [(); 2].map(|()| {
        scenario
            .add_creature(P0, "Smuggler's Copter", 3, 3)
            .as_artifact()
            .with_subtypes(vec!["Vehicle"])
            .from_oracle_text(SMUGGLERS_COPTER)
            .id()
    });
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let theirs = scenario
        .add_creature(P1, "Smuggler's Copter", 3, 3)
        .as_artifact_creature()
        .with_subtypes(vec!["Vehicle"])
        .from_oracle_text(SMUGGLERS_COPTER)
        .id();
    let mut runner = scenario.build();
    assert_eq!(effective_pt(&mut runner, crewed), (3, 3), "before crewing");

    // CR 702.122a: tap the Bears to crew the first Copter.
    for creature_ids in [vec![], vec![bears]] {
        runner
            .act(GameAction::CrewVehicle {
                vehicle_id: crewed,
                creature_ids,
            })
            .expect("crew the Copter");
    }
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&crewed]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach guard: the crewed Copter is a creature"
    );

    assert_eq!(effective_pt(&mut runner, crewed), (4, 4), "crewed");
    assert_eq!(effective_pt(&mut runner, uncrewed), (3, 3), "uncrewed");
    assert_eq!(effective_pt(&mut runner, theirs), (3, 3), "an opponent's");
    assert_eq!(effective_pt(&mut runner, bears), (2, 2), "no Vehicle");
}

const BROODWARDEN: &str = "Eldrazi Spawn creatures you control get +2/+1.";
const KOZILEKS_PREDATOR: &str = "When this creature enters, create two 0/1 colorless Eldrazi Spawn creature tokens. They have \"Sacrifice this token: Add {C}.\"";

/// CR 205.3b: Broodwarden's subject names two creature types, and a creature has
/// to have both.
#[test]
fn broodwarden_boosts_only_eldrazi_spawn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let broodwarden = scenario
        .add_creature(P0, "Broodwarden", 4, 4)
        .with_subtypes(vec!["Eldrazi", "Drone"])
        .from_oracle_text(BROODWARDEN)
        .id();
    let predator = scenario
        .add_creature_to_hand(P0, "Kozilek's Predator", 3, 3)
        .with_subtypes(vec!["Eldrazi", "Drone"])
        .from_oracle_text(KOZILEKS_PREDATOR)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let theirs = scenario
        .add_creature(P1, "Eldrazi Spawn", 0, 1)
        .with_subtypes(vec!["Eldrazi", "Spawn"])
        .id();
    let mut runner = scenario.build();
    runner.cast(predator).resolve();
    runner.advance_until_stack_empty();
    let tokens: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| *id != theirs && runner.state().objects[id].name == "Eldrazi Spawn Token")
        .collect();
    assert_eq!(tokens.len(), 2, "reach guard: the Predator's trigger");

    for token in tokens {
        assert_eq!(effective_pt(&mut runner, token), (2, 2), "Eldrazi Spawn");
    }
    assert_eq!(effective_pt(&mut runner, broodwarden), (4, 4), "no Spawn");
    assert_eq!(effective_pt(&mut runner, predator), (3, 3), "no Spawn");
    assert_eq!(effective_pt(&mut runner, theirs), (0, 1), "an opponent's");
}

const ON_THE_SHOULDERS_OF_GIANTS: &str =
    "Historic creatures you control have flying. (Artifacts, legendaries, and Sagas are historic.)";
const SUMMON_BRYNHILDR: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — Chain — Exile the top card of your library. During any turn you put a lore counter on this Saga, you may play that card.\nII, III — Gestalt Mode — When you next cast a creature spell this turn, it gains haste until end of turn.";

/// CR 700.6: On the Shoulders of Giants reaches a legendary creature, an artifact
/// creature and a Saga creature, and no other.
#[test]
fn historic_creatures_fly_on_the_shoulders_of_giants() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(
        P0,
        "On the Shoulders of Giants",
        ON_THE_SHOULDERS_OF_GIANTS,
    );
    let legendary = scenario
        .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary()
        .with_subtypes(vec!["Dog"])
        .id();
    let artifact = scenario
        .add_creature(P0, "Memnite", 1, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .id();
    let saga = scenario
        .add_creature(P0, "Summon: Brynhildr", 2, 1)
        .as_enchantment()
        .as_creature()
        .with_subtypes(vec!["Saga", "Knight"])
        .from_oracle_text(SUMMON_BRYNHILDR)
        .id();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let theirs = scenario
        .add_creature(P1, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary()
        .with_subtypes(vec!["Dog"])
        .id();
    let mut runner = scenario.build();

    for (label, id, flies) in [
        ("legendary", legendary, true),
        ("artifact", artifact, true),
        ("Saga", saga, true),
        ("not historic", bears, false),
        ("an opponent's", theirs, false),
    ] {
        assert_eq!(
            has_keyword(&mut runner, id, Keyword::Flying),
            flies,
            "{label}"
        );
    }
}

const SKELETAL_SWARMING: &str = "Each Skeleton you control has trample, attacks each combat if able, and gets +X/+0, where X is the number of other Skeletons you control.\nAt the beginning of your end step, create a tapped 1/1 black Skeleton creature token. If a creature died this turn, create two of those tokens instead.";
const REASSEMBLING_SKELETON: &str =
    "{1}{B}: Return this card from your graveyard to the battlefield tapped.";
const DRUDGE_SKELETONS: &str = "{B}: Regenerate this creature. (The next time this creature would be destroyed this turn, instead tap it, remove it from combat, and heal all damage on it.)";

/// CR 109.2 + CR 613.4c: each Skeleton counts the OTHER Skeletons its controller
/// has, so two of them are 2/1 (3/1 would count the Skeleton itself). "Attacks each
/// combat if able" is not read from Skeletal Swarming and not covered here.
#[test]
fn skeletal_swarming_counts_the_other_skeletons() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Skeletal Swarming", SKELETAL_SWARMING);
    let reassembling = scenario
        .add_creature(P0, "Reassembling Skeleton", 1, 1)
        .with_subtypes(vec!["Skeleton", "Warrior"])
        .from_oracle_text(REASSEMBLING_SKELETON)
        .id();
    let [drudge, theirs] = [P0, P1].map(|player| {
        scenario
            .add_creature(player, "Drudge Skeletons", 1, 1)
            .with_subtypes(vec!["Skeleton"])
            .from_oracle_text(DRUDGE_SKELETONS)
            .id()
    });
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let mut runner = scenario.build();

    for (label, id, pt, trample) in [
        ("Reassembling Skeleton", reassembling, (2, 1), true),
        ("Drudge Skeletons", drudge, (2, 1), true),
        ("no Skeleton", bears, (2, 2), false),
        ("an opponent's", theirs, (1, 1), false),
    ] {
        assert_eq!(effective_pt(&mut runner, id), pt, "{label}");
        assert_eq!(
            has_keyword(&mut runner, id, Keyword::Trample),
            trample,
            "{label}"
        );
    }
}
