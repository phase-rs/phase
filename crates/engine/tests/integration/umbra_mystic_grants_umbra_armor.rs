//! Umbra Mystic: "Auras attached to permanents you control have umbra armor."
//!
//! CR 303.4b + CR 611.3a + CR 702.89a: the static grants umbra armor to every
//! Aura whose current host is a permanent Umbra Mystic's controller controls,
//! regardless of who controls the Aura, re-evaluated continuously. Umbra
//! Mystic is built from its verbatim Oracle text (no hand-built static), so a
//! parser regression fails these tests. Rows follow the card's rulings.

use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Umbra Mystic (verbatim Oracle text, MTGJSON).
const UMBRA_MYSTIC: &str = "Auras attached to permanents you control have umbra armor. (If an enchanted permanent you control would be destroyed, instead remove all damage from it and destroy an Aura attached to it.)";

const HOLY_STRENGTH: &str = "Enchant creature\nEnchanted creature gets +1/+2.";
const WILD_GROWTH: &str =
    "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.";
const HYENA_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";
const RANCOR: &str = "Enchant creature\nEnchanted creature gets +2/+0 and has trample.\nWhen this Aura is put into a graveyard from the battlefield, return it to its owner's hand.";
const DEAD_WEIGHT: &str = "Enchant creature\nEnchanted creature gets -2/-2.";
const CONFISCATE: &str = "Enchant permanent\nYou control enchanted permanent.";
const DARKSTEEL_MYR: &str = "Indestructible (Damage and effects that say \"destroy\" don't destroy this creature. If its toughness is 0 or less, it still dies.)";
const VAMPIRE_NIGHTHAWK: &str = "Flying\nDeathtouch (Any amount of damage this deals to a creature is enough to destroy it.)\nLifelink (Damage dealt by this creature also causes you to gain that much life.)";

const MURDER: &str = "Destroy target creature.";
const STONE_RAIN: &str = "Destroy target land.";
const PREY_UPON: &str = "Target creature you control fights target creature you don't control. (Each deals damage equal to its power to the other.)";
const DIABOLIC_EDICT: &str = "Target player sacrifices a creature of their choice.";
const WRATH_OF_GOD: &str = "Destroy all creatures. They can't be regenerated.";
const PLANAR_CLEANSING: &str = "Destroy all nonland permanents.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

fn mystic_board() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mystic = scenario
        .add_creature_from_oracle(P0, "Umbra Mystic", 2, 2, UMBRA_MYSTIC)
        .id();
    (scenario, mystic)
}

/// A free Aura card in `player`'s hand, built from its verbatim Oracle text.
fn add_aura(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    keywords: &[&str],
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand(player, name, false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text_with_keywords(keywords, oracle)
        .id()
}

/// A free instant or sorcery in `player`'s hand.
fn add_spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    instant: bool,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, instant, oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// Hand the turn and priority to `player` so it may cast sorcery-speed spells.
fn give_turn_to(runner: &mut GameRunner, player: PlayerId) {
    runner.state_mut().active_player = player;
    runner.state_mut().priority_player = player;
    runner.state_mut().waiting_for = WaitingFor::Priority { player };
}

/// Cast `spell` (controlled by `caster`) at `targets` and resolve everything.
fn cast_at(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId, targets: &[ObjectId]) {
    give_turn_to(runner, caster);
    runner.cast(spell).target_objects(targets).resolve();
    runner.advance_until_stack_empty();
}

/// Completion boundary: back in a priority window with nothing left to resolve.
fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must settle into a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "stack must be empty");
}

fn has_umbra_armor(runner: &GameRunner, aura: ObjectId) -> bool {
    runner.state().objects[&aura].has_keyword(&Keyword::TotemArmor)
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

/// M1 (rulings 2, 5, 13, 14, 15): an opponent's Aura on your creature has umbra
/// armor; "destroy" destroys the Aura instead, removes the creature's damage,
/// and does not tap it.
#[test]
fn opponents_aura_on_your_creature_saves_it_from_destroy() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_damage_marked(1)
        .id();
    let aura = add_aura(
        &mut scenario,
        P1,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let murder = add_spell(&mut scenario, P0, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P1, aura, &[bears]);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(bears))
    );
    assert!(has_umbra_armor(&runner, aura), "P1's Aura on P0's creature");

    cast_at(&mut runner, P0, murder, &[bears]);

    assert_settled(&runner);
    let host = &runner.state().objects[&bears];
    assert_eq!(
        host.zone,
        Zone::Battlefield,
        "umbra armor saved the creature"
    );
    assert_eq!(host.damage_marked(Reader::Outside), 0, "all damage removed");
    assert!(!host.tapped, "umbra armor is not regeneration: no tap");
    assert_eq!(
        zone(&runner, aura),
        Zone::Graveyard,
        "the Aura was destroyed"
    );
}

/// M2 (ruling 5): your Aura on an opponent's creature gets no umbra armor; the
/// creature dies. Reach: your Aura on your own creature on the same board has it.
#[test]
fn your_aura_on_opponents_creature_gets_no_umbra_armor() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let their_bears = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mine = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let theirs = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let murder = add_spell(&mut scenario, P0, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, mine, &[bears]);
    cast_at(&mut runner, P0, theirs, &[their_bears]);
    assert!(has_umbra_armor(&runner, mine), "reach: the grant is live");
    assert!(!has_umbra_armor(&runner, theirs));

    cast_at(&mut runner, P0, murder, &[their_bears]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, their_bears), Zone::Graveyard);
}

/// M3 (ruling 1): the grant covers Auras on any permanent you control — a land.
#[test]
fn aura_on_your_land_saves_it_from_destroy() {
    let (mut scenario, _mystic) = mystic_board();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let growth = add_aura(&mut scenario, P0, "Wild Growth", &["enchant"], WILD_GROWTH);
    let stone_rain = add_spell(&mut scenario, P0, "Stone Rain", false, STONE_RAIN);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, growth, &[forest]);
    assert!(has_umbra_armor(&runner, growth));

    cast_at(&mut runner, P0, stone_rain, &[forest]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, forest), Zone::Battlefield);
    assert_eq!(zone(&runner, growth), Zone::Graveyard);
}

/// M4 (rulings 2, 8): two armored Auras controlled by different players on
/// your creature — you choose which one is destroyed, and only one is.
#[test]
fn two_armored_auras_prompt_their_hosts_controller_and_destroy_one() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mine = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let theirs = add_aura(
        &mut scenario,
        P1,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let murder = add_spell(&mut scenario, P1, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, mine, &[bears]);
    cast_at(&mut runner, P1, theirs, &[bears]);
    assert!(has_umbra_armor(&runner, mine) && has_umbra_armor(&runner, theirs));

    give_turn_to(&mut runner, P1);
    runner.cast(murder).target_object(bears).resolve();

    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the umbra-armor choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the enchanted creature's controller chooses");
    let sources: Vec<ObjectId> = candidates.iter().map(|c| c.source_id).collect();
    assert_eq!(sources.len(), 2);
    assert!(
        sources.contains(&mine) && sources.contains(&theirs),
        "both Auras are offered, got {sources:?}"
    );
    // The second option, so always applying the first one fails the test.
    let (kept, chosen) = (sources[0], sources[1]);
    runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("choose an Aura to destroy");
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(
        zone(&runner, chosen),
        Zone::Graveyard,
        "the chosen Aura is destroyed"
    );
    assert_eq!(
        zone(&runner, kept),
        Zone::Battlefield,
        "the other Aura stays"
    );
}

/// M5 (ruling 3): an Umbra that already has umbra armor gains a redundant
/// instance; it is still a single replacement (no choice), destroyed once.
#[test]
fn redundant_umbra_armor_is_a_single_replacement() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let umbra = add_aura(
        &mut scenario,
        P0,
        "Hyena Umbra",
        &["enchant", "umbra armor"],
        HYENA_UMBRA,
    );
    let murder = add_spell(&mut scenario, P0, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, umbra, &[bears]);
    assert!(has_umbra_armor(&runner, umbra));
    let outcome = {
        give_turn_to(&mut runner, P0);
        runner.cast(murder).target_object(bears).resolve()
    };
    let events = outcome.events().to_vec();
    drop(outcome);
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(zone(&runner, umbra), Zone::Graveyard);
    assert_eq!(battlefield_departures(&events, umbra), 1);
}

fn battlefield_departures(events: &[GameEvent], object: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), .. }
                    if *object_id == object
            )
        })
        .count()
}

/// M6 (ruling 6): an indestructible enchanted creature is not destroyed, so
/// umbra armor never applies — both stay on the battlefield.
#[test]
fn indestructible_host_leaves_umbra_armor_unused() {
    let (mut scenario, _mystic) = mystic_board();
    let myr = scenario
        .add_creature(P0, "Darksteel Myr", 0, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Myr"])
        .from_oracle_text_with_keywords(&["indestructible"], DARKSTEEL_MYR)
        .id();
    let aura = add_aura(
        &mut scenario,
        P1,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let murder = add_spell(&mut scenario, P0, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P1, aura, &[myr]);
    assert!(
        has_umbra_armor(&runner, aura),
        "reach: the Aura has umbra armor"
    );

    cast_at(&mut runner, P0, murder, &[myr]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, myr), Zone::Battlefield);
    assert_eq!(zone(&runner, aura), Zone::Battlefield);
}

/// M7 (rulings 7, 13): lethal deathtouch damage from a fight is replaced by
/// umbra armor; the creature survives with its damage removed and Rancor
/// leaves once (returning to hand by its own trigger).
#[test]
fn deathtouch_fight_damage_is_replaced_once() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let nighthawk = scenario
        .add_creature(P1, "Vampire Nighthawk", 2, 3)
        .from_oracle_text_with_keywords(&["flying", "deathtouch", "lifelink"], VAMPIRE_NIGHTHAWK)
        .id();
    let rancor = add_aura(&mut scenario, P0, "Rancor", &["enchant"], RANCOR);
    let prey_upon = add_spell(&mut scenario, P0, "Prey Upon", false, PREY_UPON);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, rancor, &[bears]);
    assert!(has_umbra_armor(&runner, rancor));
    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(4)
    );

    give_turn_to(&mut runner, P0);
    let outcome = runner
        .cast(prey_upon)
        .target_objects(&[bears, nighthawk])
        .resolve();
    let events = outcome.events().to_vec();
    drop(outcome);
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(zone(&runner, nighthawk), Zone::Graveyard);
    let host = &runner.state().objects[&bears];
    assert_eq!(host.zone, Zone::Battlefield);
    assert_eq!(host.damage_marked(Reader::Outside), 0);
    assert_eq!(zone(&runner, rancor), Zone::Hand, "Rancor's own trigger");
    assert_eq!(battlefield_departures(&events, rancor), 1);
}

/// M8 (ruling 12): sacrifice and zero toughness are not destruction — umbra
/// armor does nothing. (a) Diabolic Edict.
#[test]
fn sacrifice_is_not_replaced_by_umbra_armor() {
    let (mut scenario, mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let edict = add_spell(&mut scenario, P1, "Diabolic Edict", true, DIABOLIC_EDICT);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, aura, &[bears]);
    assert!(has_umbra_armor(&runner, aura), "reach: armored before");

    give_turn_to(&mut runner, P1);
    runner.cast(edict).target_player(P0).resolve();
    if let WaitingFor::EffectZoneChoice { .. } | WaitingFor::ChooseObjectsSelection { .. } =
        runner.state().waiting_for
    {
        runner
            .act(GameAction::SelectCards { cards: vec![bears] })
            .expect("P0 sacrifices the enchanted creature");
    }
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, mystic), Zone::Battlefield);
}

/// M8 (b): toughness reduced to 0 puts the creature into the graveyard as a
/// state-based action, which umbra armor does not replace.
#[test]
fn zero_toughness_is_not_replaced_by_umbra_armor() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let holy = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let first = add_aura(&mut scenario, P0, "Dead Weight", &["enchant"], DEAD_WEIGHT);
    let second = add_aura(&mut scenario, P0, "Dead Weight", &["enchant"], DEAD_WEIGHT);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, holy, &[bears]);
    cast_at(&mut runner, P0, first, &[bears]);
    assert_eq!(
        runner.state().objects[&bears].toughness(Reader::Outside),
        Some(2)
    );
    assert!(has_umbra_armor(&runner, holy) && has_umbra_armor(&runner, first));

    cast_at(&mut runner, P0, second, &[bears]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
}

/// M9 (ruling 15): "can't be regenerated" does not stop umbra armor. Wrath of
/// God destroys the unenchanted creature but not the enchanted one.
#[test]
fn cant_be_regenerated_does_not_stop_umbra_armor() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let aura = add_aura(
        &mut scenario,
        P1,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let wrath = add_spell(&mut scenario, P0, "Wrath of God", false, WRATH_OF_GOD);
    let mut runner = scenario.build();

    cast_at(&mut runner, P1, aura, &[bears]);
    cast_at(&mut runner, P0, wrath, &[]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(zone(&runner, aura), Zone::Graveyard);
    assert_eq!(
        zone(&runner, giant),
        Zone::Graveyard,
        "reach: no Aura, dies"
    );
}

/// D1 (ruling 4): your creature is enchanted by your Holy Strength, which is
/// itself enchanted by your Confiscate. Destroying the creature destroys Holy
/// Strength instead, and that destruction is in turn replaced by destroying
/// Confiscate: only Confiscate leaves the battlefield.
#[test]
fn aura_on_an_aura_replaces_the_destruction_twice() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let holy = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let confiscate = add_aura(&mut scenario, P0, "Confiscate", &["enchant"], CONFISCATE);
    let murder = add_spell(&mut scenario, P1, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, holy, &[bears]);
    cast_at(&mut runner, P0, confiscate, &[holy]);
    assert_eq!(
        runner.state().objects[&confiscate].attached_to,
        Some(AttachTarget::Object(holy)),
        "reach: Confiscate enchants Holy Strength"
    );
    assert!(
        has_umbra_armor(&runner, holy) && has_umbra_armor(&runner, confiscate),
        "reach: both Auras are attached to permanents P0 controls"
    );

    give_turn_to(&mut runner, P1);
    let outcome = runner.cast(murder).target_object(bears).resolve();
    let events = outcome.events().to_vec();
    drop(outcome);
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(
        zone(&runner, holy),
        Zone::Battlefield,
        "the first Aura's destruction was replaced"
    );
    assert_eq!(zone(&runner, confiscate), Zone::Graveyard);
    assert_eq!(battlefield_departures(&events, holy), 0);
    assert_eq!(battlefield_departures(&events, confiscate), 1);
}

/// D2 (ruling 10; CR 614.4 + CR 702.89a): Planar Cleansing destroys Umbra
/// Mystic, the enchanted creature and its Aura at the same time. The grant
/// exists when the destruction is replaced, so the creature survives; the Aura
/// is destroyed "two ways at once" but leaves only once.
#[test]
fn destroying_the_aura_and_its_host_at_once_destroys_the_aura_once() {
    let (mut scenario, mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let holy = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let cleansing = add_spell(
        &mut scenario,
        P1,
        "Planar Cleansing",
        false,
        PLANAR_CLEANSING,
    );
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, holy, &[bears]);
    assert!(has_umbra_armor(&runner, holy), "reach: armored before");

    give_turn_to(&mut runner, P1);
    let outcome = runner.cast(cleansing).resolve();
    let events = outcome.events().to_vec();
    drop(outcome);
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(
        zone(&runner, bears),
        Zone::Battlefield,
        "umbra armor saved it"
    );
    assert_eq!(zone(&runner, holy), Zone::Graveyard);
    assert_eq!(battlefield_departures(&events, holy), 1);
    assert_eq!(
        zone(&runner, mystic),
        Zone::Graveyard,
        "reach: Planar Cleansing destroyed the nonland permanents"
    );
}

/// M10 (a) (CR 611.3a): the grant ends when Umbra Mystic leaves; the host then
/// dies to "destroy".
#[test]
fn grant_ends_when_umbra_mystic_leaves() {
    let (mut scenario, mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let murder_mystic = add_spell(&mut scenario, P1, "Murder", true, MURDER);
    let murder_bears = add_spell(&mut scenario, P1, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, aura, &[bears]);
    assert!(has_umbra_armor(&runner, aura), "present before");

    cast_at(&mut runner, P1, murder_mystic, &[mystic]);
    assert_eq!(zone(&runner, mystic), Zone::Graveyard);
    assert!(!has_umbra_armor(&runner, aura), "absent after");

    cast_at(&mut runner, P1, murder_bears, &[bears]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
}

/// M10 (b) (CR 611.3a): the grant follows the host's controller — once an
/// opponent gains control of the host, the Aura loses umbra armor.
#[test]
fn grant_ends_when_the_host_changes_controller() {
    let (mut scenario, _mystic) = mystic_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        &["enchant"],
        HOLY_STRENGTH,
    );
    let treason = add_spell(&mut scenario, P1, "Act of Treason", false, ACT_OF_TREASON);
    let murder = add_spell(&mut scenario, P1, "Murder", true, MURDER);
    let mut runner = scenario.build();

    cast_at(&mut runner, P0, aura, &[bears]);
    assert!(has_umbra_armor(&runner, aura), "present before");

    cast_at(&mut runner, P1, treason, &[bears]);
    assert_eq!(runner.state().objects[&bears].controller, P1);
    assert!(!has_umbra_armor(&runner, aura), "absent after");

    cast_at(&mut runner, P1, murder, &[bears]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
}
