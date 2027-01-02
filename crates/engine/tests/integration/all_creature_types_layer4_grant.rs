//! "With", "gain(s)" and "is/are all creature types" change subtypes in
//! layer 4 (CR 205.3m + CR 613.1d) without granting the Changeling keyword.
//!
//! * A lord whose first application is in layer 6 (Lord of Atlantis: +1/+1 and
//!   islandwalk) fixes its affected set there (CR 613.6), so the types must
//!   already be in place when it does, and the animated object never carries
//!   the keyword (Mutavault and Faceless Haven rulings).
//! * Removing abilities in layer 6 (Dress Down) leaves a layer-4 type grant in
//!   place.
//! * A type grant needs a card type that owns creature types (CR 205.3d).
//! * Losing all creature types after a printed Changeling CDA leaves the
//!   object with none, while it keeps the Changeling ability (CR 613.3).
//!
//! Stalactite Dagger and Undercover Skrull are parsed from Oracle text at
//! test time so a parser regression is visible even with updated fixtures.
//! The other cards use generated card data.

use engine::database::CardDatabase;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{AbilityTag, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::object_data::AttachTarget;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::{assert_complete, shared_card_db};

fn db() -> &'static CardDatabase {
    shared_card_db().expect("these tests load real cards from the integration card data")
}

fn mana(colors: &[ManaType], snow: bool) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), snow, vec![]))
        .collect()
}

/// CR 205.3m: the game's creature types, as game setup installs them, then
/// the layers recomputed with them.
fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db().creature_type_vocabulary().to_vec();
    evaluate_layers(runner.state_mut());
    runner
}

fn has_subtype(runner: &GameRunner, id: ObjectId, subtype: &str) -> bool {
    runner.state().objects[&id]
        .card_types
        .subtypes
        .iter()
        .any(|s| s == subtype)
}

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn has_keyword(runner: &GameRunner, id: ObjectId, keyword: &Keyword) -> bool {
    runner.state().objects[&id].has_keyword(keyword)
}

/// The creature subtypes (per the game's installed vocabulary) currently on
/// `id`, sorted for exact-set comparison.
fn creature_subtypes(runner: &GameRunner, id: ObjectId) -> Vec<String> {
    let mut subtypes: Vec<String> = runner.state().objects[&id]
        .card_types
        .subtypes
        .iter()
        .filter(|s| runner.state().all_creature_types.contains(&s.to_string()))
        .cloned()
        .collect();
    subtypes.sort();
    subtypes.dedup();
    subtypes
}

/// CR 205.3m: `id` has exactly the game's full creature-type catalog — not
/// merely "many" subtypes.
fn assert_all_creature_types(runner: &GameRunner, id: ObjectId, what: &str) {
    let mut want = runner.state().all_creature_types.clone();
    want.sort();
    want.dedup();
    assert_eq!(
        creature_subtypes(runner, id),
        want,
        "{what}: full creature-type set"
    );
}

fn assert_creature_subtypes_eq(runner: &GameRunner, id: ObjectId, expected: &[&str], what: &str) {
    let mut want: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(creature_subtypes(runner, id), want, "{what}");
}

#[test]
fn stalactite_dagger_grants_all_types_only_to_the_current_host() {
    const DAGGER_ORACLE: &str =
        "When this Equipment enters, create a 1/1 colorless Shapeshifter creature token with changeling. (It's every creature type.)\n\
         Equipped creature gets +1/+1 and is all creature types.\n\
         Equip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dagger = scenario
        .add_artifact_to_hand_from_oracle(P0, "Stalactite Dagger", DAGGER_ORACLE)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let merfolk =
        scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Battlefield, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless; 6], false));
    let mut runner = build(scenario);

    runner.cast(dagger).resolve();
    runner.advance_until_stack_empty();
    assert_complete(runner.state());
    // CR 301.5b: the Equipment enters unattached.
    let equipment = &runner.state().objects[&dagger];
    assert_eq!(equipment.zone, Zone::Battlefield);
    assert_eq!(equipment.attached_to, None);
    assert_eq!(pt(&runner, bears), (Some(2), Some(2)));
    assert_creature_subtypes_eq(&runner, bears, &["Bear"], "unattached");
    let equip_index = equipment
        .abilities
        .iter()
        .position(|ability| ability.ability_tag == Some(AbilityTag::Equip))
        .expect("Equip {2}");

    // CR 603.6a + CR 111.2 + CR 111.3: the entry trigger creates one token
    // whose own Changeling supplies its types independently (CR 702.73a).
    let check_token = |runner: &GameRunner| {
        let mut tokens = runner.state().objects.values().filter(|o| o.is_token);
        let token = tokens.next().expect("the Shapeshifter token");
        assert!(tokens.next().is_none());
        assert_eq!(token.zone, Zone::Battlefield);
        assert_eq!(token.controller, P0);
        assert!(token.color.is_empty());
        assert_eq!(token.base_card_types.subtypes, ["Shapeshifter"]);
        assert_eq!(pt(runner, token.id), (Some(1), Some(1)));
        assert!(has_keyword(runner, token.id, &Keyword::Changeling));
        assert!(has_subtype(runner, token.id, "Goblin"));
        assert_all_creature_types(runner, token.id, "Shapeshifter token");
    };
    check_token(&runner);

    // CR 702.6a + CR 604.4: moving the Equipment moves both bonuses.
    for (host, boosted, other, base, subtype) in [
        (bears, 3, merfolk, 1, "Merfolk"),
        (merfolk, 2, bears, 2, "Bear"),
    ] {
        runner
            .activate(dagger, equip_index)
            .target_object(host)
            .resolve();
        runner.advance_until_stack_empty();
        assert_complete(runner.state());
        assert_eq!(
            runner.state().objects[&dagger].attached_to,
            Some(AttachTarget::Object(host))
        );
        assert_eq!(pt(&runner, host), (Some(boosted), Some(boosted)));
        assert!(has_subtype(&runner, host, "Goblin"));
        assert_all_creature_types(&runner, host, "equipped creature");
        assert!(!has_keyword(&runner, host, &Keyword::Changeling));
        assert_eq!(pt(&runner, other), (Some(base), Some(base)));
        assert_creature_subtypes_eq(&runner, other, &[subtype], "unequipped creature");
        check_token(&runner);
    }
}

#[test]
fn undercover_skrull_loses_the_pump_and_types_below_two_creature_cards() {
    const SKRULL_ORACLE: &str =
        "As long as there are two or more creature cards in your graveyard, this creature gets +2/+2 and is all creature types.\n\
         {T}: Add one mana of any color.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skrull = scenario
        .add_creature_to_hand_from_oracle(P0, "Undercover Skrull", 1, 1, SKRULL_ORACLE)
        .with_subtypes(vec!["Skrull", "Shapeshifter", "Villain"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Graveyard, db());
    scenario.add_real_card(P0, "Forest", Zone::Graveyard, db());
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db());
    scenario.add_real_card(P1, "Merfolk of the Pearl Trident", Zone::Graveyard, db());
    let raise_dead = scenario.add_real_card(P0, "Raise Dead", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[ManaType::Colorless, ManaType::Green, ManaType::Black],
            false,
        ),
    );
    let mut runner = build(scenario);

    runner.cast(skrull).resolve();
    runner.advance_until_stack_empty();
    assert_complete(runner.state());
    assert_eq!(runner.state().objects[&skrull].zone, Zone::Battlefield);
    assert_eq!(pt(&runner, skrull), (Some(3), Some(3)));
    assert!(has_subtype(&runner, skrull, "Goblin"));
    assert_all_creature_types(&runner, skrull, "two creature cards");
    assert!(!has_keyword(&runner, skrull, &Keyword::Changeling));

    // CR 109.5 + CR 611.3a: recheck the current controller's creature cards.
    // Neither the Forest nor the opponent's creatures count toward two.
    runner.cast(raise_dead).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    assert_complete(runner.state());
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    assert_eq!(pt(&runner, skrull), (Some(1), Some(1)));
    assert_creature_subtypes_eq(
        &runner,
        skrull,
        &["Skrull", "Shapeshifter", "Villain"],
        "one creature card",
    );
}

/// Every "with … all creature types" land animation, wherever the phrase sits
/// in the grant list, puts the land in an earlier Lord of Atlantis's set.
#[test]
fn land_animations_join_an_earlier_lords_set_without_changeling() {
    let islandwalk = Keyword::Landwalk("Island".to_string());
    for (land, mana_paid, snow, animated_pt, vigilance) in [
        ("Mutavault", 1, false, (Some(3), Some(3)), false),
        ("Faceless Haven", 3, true, (Some(5), Some(4)), true),
        ("Soulstone Sanctuary", 4, false, (Some(4), Some(4)), true),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // The lord's static ability has the earlier timestamp.
        scenario.add_real_card(P0, "Lord of Atlantis", Zone::Battlefield, db());
        let id = scenario.add_real_card(P0, land, Zone::Battlefield, db());
        scenario.with_mana_pool(P0, mana(&vec![ManaType::Colorless; mana_paid], snow));
        let mut runner = build(scenario);
        assert!(!has_subtype(&runner, id, "Merfolk"), "{land}: premise");

        runner.activate(id, 1).resolve();
        runner.advance_until_stack_empty();

        assert!(
            runner.state().objects[&id]
                .card_types
                .core_types
                .contains(&CoreType::Creature),
            "{land}: animated"
        );
        assert!(
            has_subtype(&runner, id, "Merfolk"),
            "{land}: every creature type"
        );
        assert!(
            has_subtype(&runner, id, "Goblin"),
            "{land}: every creature type"
        );
        // CR 613.6: in the lord's set from layer 6, so +1/+1 in layer 7c.
        assert_eq!(pt(&runner, id), animated_pt, "{land}: lord's +1/+1");
        assert!(
            has_keyword(&runner, id, &islandwalk),
            "{land}: lord's islandwalk"
        );
        assert_eq!(
            has_keyword(&runner, id, &Keyword::Vigilance),
            vigilance,
            "{land}: the keyword member of the same list"
        );
        assert!(
            !has_keyword(&runner, id, &Keyword::Changeling),
            "{land}: all creature types, but not the changeling ability"
        );
    }
}

/// Volatile Claws ("creatures you control get +2/+0 and gain all creature
/// types"): the resolving spell's type grant puts a Merfolk in an earlier
/// Goblin King's set.
#[test]
fn resolving_type_grant_joins_an_earlier_lords_set() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Goblin King", Zone::Battlefield, db());
    let merfolk =
        scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Battlefield, db());
    let claws = scenario.add_real_card(P0, "Volatile Claws", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[ManaType::Red, ManaType::Red, ManaType::Red, ManaType::Green],
            false,
        ),
    );
    let mut runner = build(scenario);
    assert_eq!(pt(&runner, merfolk), (Some(1), Some(1)), "premise");

    runner.cast(claws).resolve();
    runner.advance_until_stack_empty();

    assert!(has_subtype(&runner, merfolk, "Goblin"));
    // 1/1 + 2/+0 (Claws) + 1/+1 (Goblin King).
    assert_eq!(pt(&runner, merfolk), (Some(4), Some(2)));
    assert!(has_keyword(
        &runner,
        merfolk,
        &Keyword::Landwalk("Mountain".to_string())
    ));
    assert!(!has_keyword(&runner, merfolk, &Keyword::Changeling));
}

/// Dress Down ("Creatures lose all abilities") after a type grant leaves the
/// creature types in place, for the resolving-spell grant (Volatile Claws) and
/// the activated land animation (Mutavault). Coat of Arms (an artifact, so
/// it keeps its ability) counts the creature types the creatures share.
#[test]
fn ability_removal_after_a_type_grant_keeps_the_types() {
    // Resolving spell grant.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Coat of Arms", Zone::Battlefield, db());
        let piker = scenario.add_real_card(P0, "Goblin Piker", Zone::Battlefield, db());
        let merfolk =
            scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Battlefield, db());
        let claws = scenario.add_real_card(P0, "Volatile Claws", Zone::Hand, db());
        let dress_down = scenario.add_real_card(P0, "Dress Down", Zone::Hand, db());
        scenario.add_real_card(P0, "Island", Zone::Library, db());
        scenario.with_mana_pool(
            P0,
            mana(
                &[
                    ManaType::Red,
                    ManaType::Red,
                    ManaType::Red,
                    ManaType::Blue,
                    ManaType::Blue,
                ],
                false,
            ),
        );
        let mut runner = build(scenario);
        assert_eq!(
            pt(&runner, piker),
            (Some(2), Some(1)),
            "premise: no shared type"
        );

        runner.cast(claws).resolve();
        runner.advance_until_stack_empty();
        // +2/+0 (Claws) + 1/+1 (Coat of Arms: one other creature shares a type).
        assert_eq!(pt(&runner, piker), (Some(5), Some(2)));
        assert_eq!(pt(&runner, merfolk), (Some(4), Some(2)));

        runner.cast(dress_down).resolve();
        runner.advance_until_stack_empty();
        assert!(has_subtype(&runner, piker, "Merfolk"));
        assert!(has_subtype(&runner, merfolk, "Goblin"));
        assert_eq!(pt(&runner, piker), (Some(5), Some(2)));
        assert_eq!(pt(&runner, merfolk), (Some(4), Some(2)));
    }
    // Activated land animation.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Coat of Arms", Zone::Battlefield, db());
        let piker = scenario.add_real_card(P0, "Goblin Piker", Zone::Battlefield, db());
        let vault = scenario.add_real_card(P0, "Mutavault", Zone::Battlefield, db());
        let dress_down = scenario.add_real_card(P0, "Dress Down", Zone::Hand, db());
        scenario.add_real_card(P0, "Island", Zone::Library, db());
        scenario.with_mana_pool(
            P0,
            mana(
                &[ManaType::Colorless, ManaType::Blue, ManaType::Blue],
                false,
            ),
        );
        let mut runner = build(scenario);

        runner.activate(vault, 1).resolve();
        runner.advance_until_stack_empty();
        assert_eq!(pt(&runner, vault), (Some(3), Some(3)));
        assert_eq!(pt(&runner, piker), (Some(3), Some(2)));

        runner.cast(dress_down).resolve();
        runner.advance_until_stack_empty();
        assert!(has_subtype(&runner, vault, "Goblin"));
        assert_eq!(pt(&runner, vault), (Some(3), Some(3)));
        assert_eq!(pt(&runner, piker), (Some(3), Some(2)));
    }
}

/// Wings of Velis Vel: "has base power and toughness 4/4, gains all creature
/// types, and gains flying". The interior type-grant conjunct survives beside
/// the trailing keyword conjunct.
#[test]
fn interior_type_grant_conjunct_survives_a_trailing_keyword_grant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lord = scenario.add_real_card(P0, "Lord of Atlantis", Zone::Battlefield, db());
    let wings = scenario.add_real_card(P0, "Wings of Velis Vel", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue, ManaType::Blue], false));
    let mut runner = build(scenario);
    assert!(!has_subtype(&runner, lord, "Goblin"), "premise");

    runner.cast(wings).target_object(lord).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(pt(&runner, lord), (Some(4), Some(4)));
    assert!(has_keyword(&runner, lord, &Keyword::Flying));
    assert!(has_subtype(&runner, lord, "Goblin"));
    assert!(!has_keyword(&runner, lord, &Keyword::Changeling));
}

/// Amoeboid Changeling's "Target creature loses all creature types until end
/// of turn" on Universal Automaton (printed Changeling): the CDA applies first
/// in layer 4 (CR 613.3), the loss after it, so the Automaton has no creature
/// types but keeps the Changeling ability, and regains its types when the
/// effect ends.
#[test]
fn losing_all_creature_types_overrides_a_printed_changeling_until_it_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let automaton = scenario.add_real_card(P0, "Universal Automaton", Zone::Battlefield, db());
    let mut runner = build(scenario);
    assert!(
        has_subtype(&runner, automaton, "Goblin"),
        "premise: Changeling CDA"
    );

    runner
        .activate(amoeboid, 1)
        .target_object(automaton)
        .resolve();
    runner.advance_until_stack_empty();

    assert!(has_keyword(&runner, automaton, &Keyword::Changeling));
    assert!(
        runner.state().objects[&automaton]
            .card_types
            .subtypes
            .is_empty(),
        "{:?}",
        runner.state().objects[&automaton].card_types.subtypes
    );

    let turn = runner.state().turn_number;
    runner.advance_to_phase(Phase::Upkeep);
    assert!(runner.state().turn_number > turn, "the turn ended");
    assert!(has_subtype(&runner, automaton, "Goblin"));
    assert!(has_subtype(&runner, automaton, "Shapeshifter"));
}

/// Coat of Arms ("Each creature gets +1/+1 for each other creature on the
/// battlefield that shares at least one creature type with it.") counts printed
/// changelings for every creature. Once Amoeboid Changeling's "{T}: Target
/// creature loses all creature types until end of turn." resolves on Universal
/// Automaton, the Automaton shares no type, though it keeps changeling.
#[test]
fn coat_of_arms_counts_printed_changelings() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Coat of Arms", Zone::Battlefield, db());
    let automaton = scenario.add_real_card(P0, "Universal Automaton", Zone::Battlefield, db());
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let piker = scenario.add_real_card(P0, "Goblin Piker", Zone::Battlefield, db());
    let merfolk =
        scenario.add_real_card(P1, "Merfolk of the Pearl Trident", Zone::Battlefield, db());
    let mut runner = build(scenario);

    // Each changeling shares a type with the three other creatures; the Goblin
    // and the Merfolk share one only with the two changelings.
    assert_eq!(pt(&runner, automaton), (Some(4), Some(4)));
    assert_eq!(pt(&runner, amoeboid), (Some(4), Some(4)));
    assert_eq!(pt(&runner, piker), (Some(4), Some(3)));
    assert_eq!(pt(&runner, merfolk), (Some(3), Some(3)));

    runner
        .activate(amoeboid, 1)
        .target_object(automaton)
        .resolve();
    runner.advance_until_stack_empty();

    assert!(has_keyword(&runner, automaton, &Keyword::Changeling));
    assert_eq!(pt(&runner, automaton), (Some(1), Some(1)));
    assert_eq!(pt(&runner, amoeboid), (Some(3), Some(3)));
    assert_eq!(pt(&runner, piker), (Some(3), Some(2)));
    assert_eq!(pt(&runner, merfolk), (Some(2), Some(2)));
}

/// CR 205.3d: Amoeboid Changeling's "Target creature gains all creature types
/// until end of turn" on an Ensoul Artifact'd Sol Ring. Once Ensoul Artifact
/// leaves, the Ring is no longer a creature, so the grant still bound to it
/// adds no creature types.
#[test]
fn type_grant_adds_nothing_once_its_object_stops_being_a_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db());
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let ensoul = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db());
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Blue,
                ManaType::Blue,
                ManaType::White,
                ManaType::White,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    runner.cast(ensoul).target_object(ring).resolve();
    runner.advance_until_stack_empty();
    runner.activate(amoeboid, 0).target_object(ring).resolve();
    runner.advance_until_stack_empty();
    assert!(has_subtype(&runner, ring, "Merfolk"), "the animated Ring");

    runner.cast(disenchant).target_object(ensoul).resolve();
    runner.advance_until_stack_empty();

    let ring = &runner.state().objects[&ring];
    assert!(!ring.card_types.core_types.contains(&CoreType::Creature));
    assert!(
        ring.card_types.subtypes.is_empty(),
        "{:?}",
        ring.card_types.subtypes
    );
}

/// CR 613.8a + CR 205.3d: a targeted all-creature-types grant on an object
/// that is a creature only due to a continuous effect depends on that effect.
/// Scenario: Ensoul Artifact (T1) makes Sol Ring a creature. Amoeboid Changeling
/// (T2) grants all creature types to the Ring. Second Ensoul Artifact (T3) also
/// makes the Ring a creature. Disenchant destroys the first Ensoul. On recompute,
/// the grant (T2) must depend on the second Ensoul (T3) so it applies after the
/// Ring becomes a creature again, not before.
#[test]
fn type_grant_depends_on_later_animation_when_first_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db());
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let ensoul1 = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db());
    let ensoul2 = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db());
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
    let disenchant2 = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Blue,
                ManaType::White,
                ManaType::White,
                ManaType::White,
                ManaType::White,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    // First Ensoul resolves (T1)
    runner.cast(ensoul1).target_object(ring).resolve();
    runner.advance_until_stack_empty();
    // Amoeboid grants all creature types (T2)
    runner.activate(amoeboid, 0).target_object(ring).resolve();
    runner.advance_until_stack_empty();
    assert!(
        has_subtype(&runner, ring, "Merfolk"),
        "grant applies while first Ensoul active"
    );

    // Second Ensoul resolves (T3)
    runner.cast(ensoul2).target_object(ring).resolve();
    runner.advance_until_stack_empty();

    // Disenchant the first Ensoul
    runner.cast(disenchant).target_object(ensoul1).resolve();
    runner.advance_until_stack_empty();

    // The Ring is still a creature (due to second Ensoul), so the grant should
    // still apply all creature types. Before the fix, the grant (T2) would apply
    // before the second Ensoul (T3) on recompute, see no Creature type, and add nothing.
    assert!(
        has_subtype(&runner, ring, "Merfolk"),
        "grant still applies with second Ensoul"
    );
    assert!(
        has_subtype(&runner, ring, "Goblin"),
        "all creature types present"
    );

    // Now remove the second Ensoul too
    runner.cast(disenchant2).target_object(ensoul2).resolve();
    runner.advance_until_stack_empty();

    let ring_obj = &runner.state().objects[&ring];
    assert!(!ring_obj.card_types.core_types.contains(&CoreType::Creature));
    assert!(
        ring_obj.card_types.subtypes.is_empty(),
        "{:?}",
        ring_obj.card_types.subtypes
    );
}

/// CR 702.73a + CR 707.9: Omni-Changeling ("You may have this creature enter as
/// a copy of any creature on the battlefield, except it has changeling") enters
/// as a copy of Lord of Atlantis. The copy exception installs the Changeling
/// characteristic-defining ability, so it has every creature type. Amoeboid
/// Changeling's "{T}: Target creature loses all creature types until end of
/// turn" then strips those types but leaves the Changeling ability, and they do
/// NOT return after the layer pass (the keyword fixup sees the CDA and leaves
/// the type loss alone). They return once the loss effect ends.
#[test]
fn copy_with_changeling_exception_keeps_changeling_after_type_loss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lord = scenario.add_real_card(P0, "Lord of Atlantis", Zone::Battlefield, db());
    let omni = scenario.add_real_card(P0, "Omni-Changeling", Zone::Hand, db());
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Blue,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    // Omni-Changeling enters as a copy of Lord of Atlantis, except it has changeling.
    runner
        .cast(omni)
        .replacement_choice(0)
        .copy_target(lord)
        .resolve();
    runner.advance_until_stack_empty();

    assert!(
        has_keyword(&runner, omni, &Keyword::Changeling),
        "the copy has changeling"
    );
    assert!(
        has_subtype(&runner, omni, "Merfolk"),
        "the copy has every creature type"
    );

    // "{T}: Target creature loses all creature types until end of turn."
    runner.activate(amoeboid, 1).target_object(omni).resolve();
    runner.advance_until_stack_empty();

    assert!(
        has_keyword(&runner, omni, &Keyword::Changeling),
        "loses all creature types, but keeps changeling"
    );
    assert!(
        runner.state().objects[&omni].card_types.subtypes.is_empty(),
        "no creature types while the loss effect applies: {:?}",
        runner.state().objects[&omni].card_types.subtypes
    );

    // The loss is "until end of turn": the types return on the next turn.
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("declare no attackers");
    runner.advance_to_end_step();
    let turn = runner.state().turn_number;
    runner.advance_to_upkeep();
    assert!(runner.state().turn_number > turn, "the turn ended");
    assert!(
        has_subtype(&runner, omni, "Merfolk"),
        "the creature types return once the loss effect ends"
    );
    assert!(has_keyword(&runner, omni, &Keyword::Changeling));
}

/// CR 702.73a + CR 604.3a: the token-copy sibling of the case above. Dominion
/// Infiltration ("For each of them, create a token that's a copy of that
/// creature, except it has changeling.") copies an opponent's Lord of Atlantis.
/// Changeling acquired through the copy effect is the characteristic-defining
/// ability, so Amoeboid Changeling's "{T}: Target creature loses all creature
/// types until end of turn" leaves the token with changeling and no creature
/// types, rather than the keyword fixup adding them all back.
#[test]
fn token_copy_with_changeling_exception_keeps_changeling_after_type_loss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lord = scenario.add_real_card(P1, "Lord of Atlantis", Zone::Battlefield, db());
    let infiltration = scenario.add_real_card(P0, "Dominion Infiltration", Zone::Hand, db());
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Colorless,
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    runner
        .cast(infiltration)
        .x(1)
        .target_objects(&[lord])
        .resolve();
    runner.advance_until_stack_empty();

    let token = runner
        .state()
        .objects
        .values()
        .find(|object| {
            object.is_token && object.controller == P0 && object.name == "Lord of Atlantis"
        })
        .map(|object| object.id)
        .expect("Dominion Infiltration creates a copy of Lord of Atlantis");
    assert!(
        has_keyword(&runner, token, &Keyword::Changeling),
        "the copy has changeling"
    );
    assert!(
        has_subtype(&runner, token, "Goblin"),
        "the copy has every creature type"
    );

    // "{T}: Target creature loses all creature types until end of turn."
    runner.activate(amoeboid, 1).target_object(token).resolve();
    runner.advance_until_stack_empty();

    assert!(
        has_keyword(&runner, token, &Keyword::Changeling),
        "loses all creature types, but keeps changeling"
    );
    assert!(
        runner.state().objects[&token]
            .card_types
            .subtypes
            .is_empty(),
        "no creature types while the loss effect applies: {:?}",
        runner.state().objects[&token].card_types.subtypes
    );
}

/// CR 613.8a: the grant depends only on an effect that gives *its own
/// recipient* a card type owning creature types. Amoeboid Changeling is already
/// a creature, so Mutavault's animation doesn't move its older grant after the
/// newer "loses all creature types" (CR 613.7).
#[test]
fn animating_an_unrelated_land_keeps_a_resolved_type_loss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let other = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let vault = scenario.add_real_card(P0, "Mutavault", Zone::Battlefield, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless], false));
    let mut runner = build(scenario);

    runner.activate(target, 0).target_object(target).resolve();
    runner.advance_until_stack_empty();
    runner.activate(other, 1).target_object(target).resolve();
    runner.advance_until_stack_empty();
    assert!(runner.state().objects[&target]
        .card_types
        .subtypes
        .is_empty());

    runner.activate(vault, 1).resolve();
    runner.advance_until_stack_empty();

    assert!(has_subtype(&runner, vault, "Goblin"), "reach: animated");
    let subtypes = &runner.state().objects[&target].card_types.subtypes;
    assert!(subtypes.is_empty(), "{subtypes:?}");
}

/// CR 613.8a + CR 613.8c: the dependency ends once one animation has applied.
/// With an older Ensoul Artifact on the Ring, a grant and then a loss keep
/// their timestamp order when a second Ensoul Artifact arrives.
#[test]
fn second_animation_keeps_a_type_loss_newer_than_the_grant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db());
    let granter = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let remover = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let ensoul1 = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db());
    let ensoul2 = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue; 4], false));
    let mut runner = build(scenario);

    runner.cast(ensoul1).target_object(ring).resolve();
    runner.advance_until_stack_empty();
    runner.activate(granter, 0).target_object(ring).resolve();
    runner.advance_until_stack_empty();
    assert!(has_subtype(&runner, ring, "Goblin"), "premise: granted");
    runner.activate(remover, 1).target_object(ring).resolve();
    runner.advance_until_stack_empty();
    runner.cast(ensoul2).target_object(ring).resolve();
    runner.advance_until_stack_empty();

    let subtypes = &runner.state().objects[&ring].card_types.subtypes;
    assert!(subtypes.is_empty(), "{subtypes:?}");
}

/// CR 613.8a + CR 613.8c: the grant's dependency is reevaluated as layer 4
/// applies effects. Amoeboid Changeling gives itself every creature type, then
/// Song of the Dryads ("Enchanted permanent is a colorless Forest land") and
/// Nature's Revolt ("All lands are 2/2 creatures that are still lands")
/// arrive. Song changes what the grant does, so it applies first; once it has,
/// Nature's Revolt is what makes the grant add types again, so the grant waits
/// for it too. Amoeboid's printed changeling applied before Song (CR 613.3), so
/// only the grant can give it creature types here.
#[test]
fn type_grant_waits_for_a_later_animation_after_a_type_reset() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    let revolt = scenario.add_real_card(P0, "Nature's Revolt", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Green; 8], false));
    let mut runner = build(scenario);

    runner
        .activate(amoeboid, 0)
        .target_object(amoeboid)
        .resolve();
    runner.advance_until_stack_empty();
    runner.cast(song).target_object(amoeboid).resolve();
    runner.advance_until_stack_empty();
    let object = &runner.state().objects[&amoeboid];
    assert_eq!(object.card_types.core_types, vec![CoreType::Land]);
    assert_eq!(object.card_types.subtypes, vec!["Forest".to_string()]);

    runner.cast(revolt).resolve();
    runner.advance_until_stack_empty();

    let core_types = &runner.state().objects[&amoeboid].card_types.core_types;
    assert!(
        core_types.contains(&CoreType::Land) && core_types.contains(&CoreType::Creature),
        "{core_types:?}"
    );
    assert_eq!(pt(&runner, amoeboid), (Some(2), Some(2)));
    assert!(has_subtype(&runner, amoeboid, "Forest"));
    assert!(has_subtype(&runner, amoeboid, "Merfolk"));
    assert!(has_subtype(&runner, amoeboid, "Goblin"));
}

/// CR 613.8a + CR 613.8b: the sibling of the case above where the later
/// animation reads subtypes. Life and Limb ("All Forests and all Saprolings are
/// 1/1 green Saproling creatures and Forest lands in addition to their other
/// types") reaches Amoeboid Changeling once Song of the Dryads has made it a
/// Forest. Applying the grant then doesn't change what Life and Limb applies
/// to (Amoeboid is already a Forest, and not a creature), so Life and Limb
/// doesn't depend on the grant; the grant depends on Life and Limb and waits
/// for it. No false loop puts the older grant first.
#[test]
fn type_grant_waits_for_a_later_subtype_reading_animation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    let life_and_limb = scenario.add_real_card(P0, "Life and Limb", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Green; 7], false));
    let mut runner = build(scenario);

    runner
        .activate(amoeboid, 0)
        .target_object(amoeboid)
        .resolve();
    runner.advance_until_stack_empty();
    runner.cast(song).target_object(amoeboid).resolve();
    runner.advance_until_stack_empty();
    let object = &runner.state().objects[&amoeboid];
    assert_eq!(object.card_types.core_types, vec![CoreType::Land]);
    assert_eq!(object.card_types.subtypes, vec!["Forest".to_string()]);

    runner.cast(life_and_limb).resolve();
    runner.advance_until_stack_empty();

    let core_types = &runner.state().objects[&amoeboid].card_types.core_types;
    assert!(
        core_types.contains(&CoreType::Land) && core_types.contains(&CoreType::Creature),
        "{core_types:?}"
    );
    assert_eq!(pt(&runner, amoeboid), (Some(1), Some(1)));
    for subtype in ["Forest", "Saproling", "Merfolk", "Goblin"] {
        assert!(has_subtype(&runner, amoeboid, subtype), "{subtype}");
    }
}

/// CR 613.8a + CR 613.8b + CR 613.6: the positive direction of the live
/// reverse edge. With Life and Limb ("All Forests and all Saprolings are 1/1
/// green Saproling creatures and Forest lands in addition to their other
/// types") already on the battlefield, Amoeboid Changeling's grant gives
/// Grizzly Bears Saproling, changing what Life and Limb applies to. Life and
/// Limb waits for the grant in layer 4, so the Bears enter its set and end a
/// 1/1 Forest land creature (and the same holds for a self-animating Mutavault
/// whose own layer-4 effect makes it a creature with Saproling).
#[test]
fn older_subtype_reading_animation_waits_for_a_type_grant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Life and Limb enters first so timestamp order alone would skip the Bears.
    scenario.add_real_card(P0, "Life and Limb", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let mutavault = scenario.add_real_card(P0, "Mutavault", Zone::Battlefield, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless], false));
    let mut runner = build(scenario);
    assert!(!runner.state().objects[&bears]
        .card_types
        .core_types
        .contains(&CoreType::Land));
    assert_eq!(pt(&runner, bears), (Some(2), Some(2)));
    assert!(!has_subtype(&runner, mutavault, "Forest"));

    runner.activate(amoeboid, 0).target_object(bears).resolve();
    runner.advance_until_stack_empty();

    let bears_types = &runner.state().objects[&bears].card_types;
    assert!(
        bears_types.core_types.contains(&CoreType::Land)
            && bears_types.core_types.contains(&CoreType::Creature),
        "{bears_types:?}"
    );
    assert_eq!(pt(&runner, bears), (Some(1), Some(1)));
    for subtype in ["Forest", "Saproling", "Bear", "Merfolk"] {
        assert!(has_subtype(&runner, bears, subtype), "{subtype}");
    }

    // Sibling: a land animation whose own layer-4 effect establishes Creature
    // before AddAllCreatureTypes also brings itself into an older Life and
    // Limb's set (becoming a Forest land creature with Saproling; its later
    // layer-7b 2/2 timestamp still wins over Life and Limb's 1/1).
    runner.activate(mutavault, 1).resolve();
    runner.advance_until_stack_empty();

    let vault_types = &runner.state().objects[&mutavault].card_types;
    assert!(
        vault_types.core_types.contains(&CoreType::Land)
            && vault_types.core_types.contains(&CoreType::Creature),
        "{vault_types:?}"
    );
    assert_eq!(pt(&runner, mutavault), (Some(2), Some(2)));
    for subtype in ["Forest", "Saproling", "Merfolk"] {
        assert!(has_subtype(&runner, mutavault, subtype), "{subtype}");
    }
}

/// CR 707.9d + CR 702.73a: The Scarab God's "except it's a 4/4 black Zombie"
/// supplies the creature types, so Universal Automaton's changeling (their
/// characteristic-defining ability) isn't copied: the token is no Merfolk and
/// an earlier Lord of Atlantis ignores it.
#[test]
fn token_copy_that_sets_creature_types_does_not_copy_changeling() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Lord of Atlantis", Zone::Battlefield, db());
    let scarab_god = scenario.add_real_card(P0, "The Scarab God", Zone::Battlefield, db());
    let donor = scenario.add_real_card(P0, "Universal Automaton", Zone::Graveyard, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Black,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    runner
        .activate(scarab_god, 0)
        .target_object(donor)
        .resolve();
    runner.advance_until_stack_empty();

    let token = runner
        .state()
        .objects
        .values()
        .find(|object| object.is_token && object.name == "Universal Automaton")
        .expect("The Scarab God creates the token");
    assert_eq!(token.card_types.subtypes, vec!["Zombie"]);
    let id = token.id;
    assert!(!has_keyword(&runner, id, &Keyword::Changeling));
    assert_eq!(pt(&runner, id), (Some(4), Some(4)));
    assert!(!has_keyword(
        &runner,
        id,
        &Keyword::Landwalk("Island".to_string())
    ));
}

/// Cast Conspiracy ("As this enchantment enters, choose a creature type.
/// Creatures you control are the chosen type. ...") naming Bear.
fn cast_conspiracy_naming_bear(runner: &mut GameRunner, conspiracy: ObjectId) {
    runner.cast(conspiracy).choose_option("Bear").resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&conspiracy].zone,
        Zone::Battlefield,
        "reach: Conspiracy resolved"
    );
}

/// CR 613.8a + CR 613.3 + CR 205.1a: Maskwood Nexus ("Creatures you control
/// are every creature type.") and Conspiracy ("Creatures you control are the
/// chosen type.") apply to the same creatures, and neither changes card types,
/// so neither changes what the other applies to or what it does. They apply in
/// timestamp order, and the newer one decides Grizzly Bears' creature types:
/// Conspiracy's chosen type replaces every creature type, while a newer Nexus
/// adds every creature type over the chosen one.
#[test]
fn every_creature_type_grant_and_chosen_type_setting_apply_in_timestamp_order() {
    // Older Maskwood Nexus, newer Conspiracy naming Bear: the Bears are a Bear only.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db());
    let conspiracy = scenario.add_real_card(P0, "Conspiracy", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Black; 5], false));
    let mut runner = build(scenario);
    assert!(
        has_subtype(&runner, bears, "Merfolk"),
        "reach: Maskwood Nexus gives the Bears every creature type"
    );

    cast_conspiracy_naming_bear(&mut runner, conspiracy);

    assert_eq!(
        runner.state().objects[&bears].card_types.subtypes,
        vec!["Bear".to_string()]
    );

    // Older Conspiracy naming Bear, newer Maskwood Nexus: every creature type.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let conspiracy = scenario.add_real_card(P0, "Conspiracy", Zone::Hand, db());
    let nexus = scenario.add_real_card(P0, "Maskwood Nexus", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Black,
                ManaType::Black,
                ManaType::Black,
                ManaType::Black,
                ManaType::Black,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    cast_conspiracy_naming_bear(&mut runner, conspiracy);
    assert_eq!(
        runner.state().objects[&bears].card_types.subtypes,
        vec!["Bear".to_string()]
    );
    runner.cast(nexus).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&nexus].zone, Zone::Battlefield);

    for subtype in ["Bear", "Merfolk", "Goblin"] {
        assert!(has_subtype(&runner, bears, subtype), "{subtype}");
    }
}

/// CR 613.8a: the grant's other dependencies are decided by the same live
/// check. An older Maskwood Nexus depends on a newer Nature's Revolt ("All
/// lands are 2/2 creatures that are still lands."), which changes what the
/// Nexus applies to: the Forest becomes a creature you control and gets every
/// creature type. A newer Song of the Dryads ("Enchanted permanent is a
/// colorless Forest land.") on an older Nexus removes the abilities of the
/// Nexus (CR 305.7), which changes the existence of its effect, so Song applies
/// first and Grizzly Bears keep only Bear.
#[test]
fn every_creature_type_grant_waits_for_effects_that_change_its_set_or_existence() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let revolt = scenario.add_real_card(P0, "Nature's Revolt", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Green; 5], false));
    let mut runner = build(scenario);
    assert!(!has_subtype(&runner, forest, "Merfolk"));

    runner.cast(revolt).resolve();
    runner.advance_until_stack_empty();

    let core_types = &runner.state().objects[&forest].card_types.core_types;
    assert!(
        core_types.contains(&CoreType::Land) && core_types.contains(&CoreType::Creature),
        "{core_types:?}"
    );
    for subtype in ["Forest", "Merfolk", "Goblin"] {
        assert!(has_subtype(&runner, forest, subtype), "{subtype}");
    }

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let nexus = scenario.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Green; 3], false));
    let mut runner = build(scenario);
    assert!(has_subtype(&runner, bears, "Merfolk"));

    runner.cast(song).target_object(nexus).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&nexus].card_types.subtypes,
        vec!["Forest".to_string()],
        "reach: Song of the Dryads made the Nexus a Forest"
    );
    assert_eq!(
        runner.state().objects[&bears].card_types.subtypes,
        vec!["Bear".to_string()]
    );
}

/// Drive the game until a trigger is on the stack at a priority window,
/// handling target selection and ordering. The target slot must explicitly
/// choose `preferred` — taking the first legal target could silently pick a
/// different permanent and void the response window under test.
fn pump_until_trigger_on_stack(runner: &mut GameRunner, preferred: ObjectId) {
    for _ in 0..64 {
        let wf = runner.state().waiting_for.clone();
        match wf {
            engine::types::game_state::WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let slot = &target_slots[selection.current_slot];
                let preferred_ref = TargetRef::Object(preferred);
                assert!(
                    slot.legal_targets.contains(&preferred_ref),
                    "preferred trigger target must be legal for this slot: {:?}",
                    slot.legal_targets
                );
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(preferred_ref),
                    })
                    .expect("choose trigger target must be accepted");
            }
            engine::types::game_state::WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            engine::types::game_state::WaitingFor::Priority { .. } => break,
            _ => break,
        }
    }
}

/// Advance through public priority passes (declaring no attackers or
/// blockers) until `player` holds priority in their precombat main phase.
/// `advance_to_phase` is not usable for untap-step checkpoints: its
/// auto-advance passes empty priority windows and can overshoot whole turns.
fn advance_to_main_of(runner: &mut GameRunner, player: engine::types::player::PlayerId) {
    for _ in 0..256 {
        if runner.state().active_player == player && runner.state().phase == Phase::PreCombatMain {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player),
                "expected priority for {player:?} in main phase, got {:?}",
                runner.state().waiting_for
            );
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            ref other => {
                panic!("unexpected prompt advancing to {player:?}'s main phase: {other:?}")
            }
        }
    }
    panic!("did not reach main phase for {player:?}");
}

/// CR 613.8b + CR 205.3d + CR 611.2c: Volatile Claws ("creatures you control
/// gain all creature types") + Life and Limb ("All Forests and all Saprolings
/// are 1/1 green Saproling creatures") form a dependency loop. When Flickerwisp
/// exiles Life and Limb and it returns (newer timestamp, CR 613.7d), the loop
/// resolves in timestamp order: Claws (older) applies first when the Forest is
/// not yet a creature, so CR 205.3d prevents it from granting creature types to
/// the Forest. Life and Limb then applies, making the Forest a Saproling. The
/// Flickerwisp, which was a creature when Claws resolved, gets every creature
/// type from Claws.
#[test]
fn volatile_claws_life_and_limb_flickerwisp_dependency_loop() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // P0 controls Life and Limb and a Forest
    let life_and_limb = scenario.add_real_card(P0, "Life and Limb", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    // Flickerwisp in hand to target Life and Limb
    let flickerwisp = scenario.add_real_card(P0, "Flickerwisp", Zone::Hand, db());
    // Volatile Claws in hand to cast in response
    let claws = scenario.add_real_card(P0, "Volatile Claws", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::White,
                ManaType::White,
                ManaType::Colorless,
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    // Premise: Forest is a 1/1 Saproling creature due to Life and Limb
    assert!(has_subtype(&runner, forest, "Saproling"));
    assert_eq!(pt(&runner, forest), (Some(1), Some(1)));

    // Cast Flickerwisp targeting Life and Limb
    let mut commit = runner
        .cast(flickerwisp)
        .target_object(life_and_limb)
        .commit();
    // Resolve Flickerwisp spell: it enters battlefield, ETB trigger goes on stack
    // Pass priority until the spell resolves (stack shrinks from 1 to 0)
    let initial_stack_len = commit.state().stack.len();
    while commit.state().stack.len() >= initial_stack_len {
        match commit.state().waiting_for {
            WaitingFor::Priority { .. } => {
                commit.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::TriggerTargetSelection { .. } => break,
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(commit.state_mut());
            }
            _ => break,
        }
    }
    // Drive until the ETB trigger is on the stack at a priority window
    pump_until_trigger_on_stack(&mut runner, life_and_limb);

    // Checkpoint: Life and Limb is still on battlefield, Flickerwisp's ETB trigger
    // is on the stack targeting Life and Limb
    assert_eq!(
        runner.state().objects[&life_and_limb].zone,
        Zone::Battlefield,
        "Life and Limb must still be on battlefield when Claws resolves"
    );
    assert!(
        runner.state().stack.iter().any(|entry| {
            matches!(&entry.kind, StackEntryKind::TriggeredAbility { ability, .. } if ability.targets == vec![TargetRef::Object(life_and_limb)])
        }),
        "Flickerwisp's ETB trigger must be on stack targeting Life and Limb"
    );

    // In response to the ETB trigger, cast Volatile Claws and resolve ONLY
    // Claws: pass priority item-by-item until Claws leaves the stack while
    // Flickerwisp's trigger is still pending (CR 117.4). A driver that drains
    // the whole stack would exile Life and Limb first and never capture the
    // Forest in Claws's resolution-time set (CR 611.2c).
    let mut claws_commit = runner.cast(claws).commit();
    let mut guard = 0;
    while claws_commit
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == claws)
    {
        guard += 1;
        assert!(
            guard < 64,
            "Volatile Claws never resolved; waiting_for = {:?}, stack = {:?}",
            claws_commit.state().waiting_for,
            claws_commit.state().stack
        );
        match claws_commit.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(
                    claws_commit.state_mut(),
                );
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                panic!("Volatile Claws must not surface a target-selection prompt")
            }
            _ => {
                claws_commit
                    .act(GameAction::PassPriority)
                    .expect("pass priority while resolving Volatile Claws");
            }
        }
    }
    drop(claws_commit);

    // Checkpoint: Claws resolved while Life and Limb was still on the
    // battlefield and the exile trigger was still pending. The Forest —
    // a 1/1 Saproling creature then — is in Claws's fixed set: 3/1 with
    // every creature type.
    assert_eq!(
        runner.state().objects[&life_and_limb].zone,
        Zone::Battlefield,
        "checkpoint: Life and Limb must still be present after Claws resolves"
    );
    assert!(
        runner.state().stack.iter().any(|entry| {
            matches!(&entry.kind, StackEntryKind::TriggeredAbility { ability, .. } if ability.targets == vec![TargetRef::Object(life_and_limb)])
        }),
        "checkpoint: Flickerwisp's trigger must still be pending after Claws resolves"
    );
    assert_eq!(
        pt(&runner, forest),
        (Some(3), Some(1)),
        "checkpoint: Forest 1/1 Saproling + Claws +2/+0 while trigger pending"
    );
    assert_all_creature_types(
        &runner,
        forest,
        "checkpoint: Forest gained every creature type from Claws",
    );

    // Now resolve the ETB trigger (which exiles Life and Limb).
    runner.advance_until_stack_empty();

    // Checkpoint: Life and Limb is exiled, Flickerwisp is on battlefield
    assert_eq!(
        runner.state().objects[&life_and_limb].zone,
        Zone::Exile,
        "Life and Limb must be exiled after ETB trigger resolves"
    );
    assert!(
        runner.state().objects[&flickerwisp]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "Flickerwisp must be on battlefield"
    );

    // Flickerwisp has every creature type from Claws (it was a creature when
    // Claws resolved).
    assert_all_creature_types(
        &runner,
        flickerwisp,
        "Flickerwisp gained every creature type from Claws",
    );

    // Advance to end step where Life and Limb returns
    // (Flickerwisp's delayed return trigger fires at beginning of end step)
    runner.advance_to_phase(Phase::End);
    runner.advance_until_stack_empty();

    // Life and Limb has returned with a newer timestamp (CR 613.7d)
    // Dependency loop: Claws (older timestamp) vs Life and Limb (newer)
    // CR 613.8b: apply in timestamp order -> Claws first, then Life and Limb
    // When Claws applies first, Forest is not yet a creature (Life and Limb
    // hasn't applied in this pass), so CR 205.3d prevents creature types
    // Then Life and Limb applies, making Forest a Saproling

    // After Life and Limb returns and before cleanup:
    let forest_obj = &runner.state().objects[&forest];
    // Forest should only have Saproling as creature subtype (from Life and Limb)
    // Use the game state's all_creature_types which includes token types like Saproling
    let creature_subtypes: Vec<_> = forest_obj
        .card_types
        .subtypes
        .iter()
        .filter(|s| runner.state().all_creature_types.contains(&s.to_string()))
        .cloned()
        .collect();
    // Should only have Saproling (from Life and Limb), not all creature types
    assert_eq!(
        creature_subtypes,
        vec!["Saproling".to_string()],
        "Forest should only have Saproling: {:?}",
        forest_obj.card_types.subtypes
    );

    // Forest should be 3/1: 1/1 from Life and Limb +2/+0 from Claws (applied when Forest was a creature)
    assert_eq!(pt(&runner, forest), (Some(3), Some(1)));

    // Flickerwisp should have every creature type (from Volatile Claws)
    assert_all_creature_types(
        &runner,
        flickerwisp,
        "Flickerwisp keeps every creature type after Life and Limb returns",
    );
}

/// CR 611.2c: Volatile Claws ("creatures you control get +2/+0 and gain all
/// creature types") fixes its affected set at resolution. A creature that
/// enters the battlefield after Claws resolves should NOT be affected.
#[test]
fn volatile_claws_does_not_affect_later_entrants() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // No creatures initially
    let claws = scenario.add_real_card(P0, "Volatile Claws", Zone::Hand, db());
    let grizzly_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
                ManaType::Green,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    // Cast Volatile Claws with no creatures on battlefield
    runner.cast(claws).resolve();
    runner.advance_until_stack_empty();

    // No creatures were affected (empty affected set fixed at resolution)
    // Now cast Grizzly Bears - it should NOT get the Claws bonus
    runner.cast(grizzly_bears).resolve();
    runner.advance_until_stack_empty();

    let bears_obj = &runner.state().objects[&grizzly_bears];
    // Should be a vanilla 2/2 Bear, not 4/2 with all creature types
    assert_eq!(pt(&runner, grizzly_bears), (Some(2), Some(2)));
    assert!(has_subtype(&runner, grizzly_bears, "Bear"));
    // Should not have all creature types (only Bear)
    let creature_subtype_count = bears_obj
        .card_types
        .subtypes
        .iter()
        .filter(|s| runner.state().all_creature_types.contains(&s.to_string()))
        .count();
    assert_eq!(
        creature_subtype_count, 1,
        "Grizzly Bears should only have Bear subtype, got: {:?}",
        bears_obj.card_types.subtypes
    );
    assert!(!has_keyword(&runner, grizzly_bears, &Keyword::Changeling));
}

/// CR 611.2c + CR 613.6: Volatile Claws with a nonempty affected set at
/// resolution. A creature that enters the battlefield after Claws resolves
/// should NOT be affected, and the original recipient should NOT get the
/// bonus applied again.
#[test]
fn volatile_claws_nonempty_fixed_set_excludes_later_entrant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // One Grizzly Bears already on battlefield
    let bears1 = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let claws = scenario.add_real_card(P0, "Volatile Claws", Zone::Hand, db());
    let bears2 = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
                ManaType::Green,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);

    // Premise: bears1 is a vanilla 2/2 Bear
    assert_eq!(pt(&runner, bears1), (Some(2), Some(2)));

    // Cast Volatile Claws with one creature on battlefield
    runner.cast(claws).resolve();
    runner.advance_until_stack_empty();

    // bears1 should get +2/+0 and all creature types -> 4/2 with all types
    assert_eq!(pt(&runner, bears1), (Some(4), Some(2)));
    let bears1_subtype_count = runner.state().objects[&bears1]
        .card_types
        .subtypes
        .iter()
        .filter(|s| runner.state().all_creature_types.contains(&s.to_string()))
        .count();
    assert!(
        bears1_subtype_count > 20,
        "bears1 should have all creature types"
    );

    // Now cast the second Grizzly Bears - it should NOT get the Claws bonus
    runner.cast(bears2).resolve();
    runner.advance_until_stack_empty();

    // bears1 should remain 4/2 with all creature types (not 6/2)
    assert_eq!(pt(&runner, bears1), (Some(4), Some(2)));
    let bears1_subtype_count_after = runner.state().objects[&bears1]
        .card_types
        .subtypes
        .iter()
        .filter(|s| runner.state().all_creature_types.contains(&s.to_string()))
        .count();
    assert!(
        bears1_subtype_count_after > 20,
        "bears1 should still have all creature types"
    );

    // bears2 should be a vanilla 2/2 Bear with only Bear subtype
    assert_eq!(pt(&runner, bears2), (Some(2), Some(2)));
    let bears2_subtype_count = runner.state().objects[&bears2]
        .card_types
        .subtypes
        .iter()
        .filter(|s| runner.state().all_creature_types.contains(&s.to_string()))
        .count();
    assert_eq!(
        bears2_subtype_count,
        1,
        "bears2 should only have Bear subtype, got: {:?}",
        runner.state().objects[&bears2].card_types.subtypes
    );
    assert!(!has_keyword(&runner, bears2, &Keyword::Changeling));
}

/// CR 611.2c + CR 613.8a: the original recipient must be an object Life and
/// Limb does NOT already see, or the board cannot distinguish a dependency
/// preview that fabricates a loop. Grizzly Bears is not a Forest and not a
/// Saproling until Volatile Claws makes it one; only then does Life and Limb
/// apply to it (reverse dependency). A Forest played after Claws resolves
/// must get Life and Limb's 1/1 Saproling but none of Claws's set.
#[test]
fn volatile_claws_later_forest_does_not_create_false_dependency() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Life and Limb + a non-Forest creature (Grizzly Bears) on the battlefield.
    let _life_and_limb = scenario.add_real_card(P0, "Life and Limb", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let claws = scenario.add_real_card(P0, "Volatile Claws", Zone::Hand, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(
            &[ManaType::Red, ManaType::Red, ManaType::Red, ManaType::Green],
            false,
        ),
    );
    let mut runner = build(scenario);

    // Premise: the Bears is a plain 2/2 Bear. Life and Limb does not see it —
    // it is neither a Forest nor a Saproling yet.
    assert_eq!(pt(&runner, bears), (Some(2), Some(2)));
    assert_creature_subtypes_eq(&runner, bears, &["Bear"], "premise: plain Bear");
    assert!(
        !has_subtype(&runner, bears, "Forest"),
        "premise: not a Forest"
    );
    assert!(
        !has_subtype(&runner, bears, "Saproling"),
        "premise: not a Saproling"
    );

    runner.cast(claws).resolve();
    runner.advance_until_stack_empty();

    // Claws makes the Bears every creature type — including Saproling — so
    // Life and Limb now applies: the Bears is a 1/1 Forest Saproling land
    // creature plus Claws's +2/+0, i.e. 3/1 with every creature type.
    assert_eq!(pt(&runner, bears), (Some(3), Some(1)));
    assert_all_creature_types(&runner, bears, "Bears gained every creature type");
    assert!(
        has_subtype(&runner, bears, "Forest"),
        "Bears is a Forest land"
    );
    assert!(has_subtype(&runner, bears, "Saproling"));
    let bears_obj = &runner.state().objects[&bears];
    assert!(bears_obj.card_types.core_types.contains(&CoreType::Land));
    assert!(bears_obj
        .card_types
        .core_types
        .contains(&CoreType::Creature));

    // Play a Forest AFTER Claws resolved. Life and Limb makes it a 1/1
    // Saproling, but Claws's affected set was fixed at resolution (CR 611.2c):
    // the later Forest gets none of Claws.
    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("the land is playable");
    runner.advance_until_stack_empty();

    let forest_obj = &runner.state().objects[&forest];
    assert!(forest_obj.card_types.core_types.contains(&CoreType::Land));
    assert!(forest_obj
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert_eq!(pt(&runner, forest), (Some(1), Some(1)));
    assert!(has_subtype(&runner, forest, "Forest"));
    assert_creature_subtypes_eq(
        &runner,
        forest,
        &["Saproling"],
        "later Forest: Saproling is its only creature subtype",
    );

    // The original recipient is unchanged by the later entrant.
    assert_eq!(pt(&runner, bears), (Some(3), Some(1)));
    assert_all_creature_types(&runner, bears, "Bears unchanged by later Forest");
}

/// CR 611.2a + CR 502.3: Rhonas's Last Stand ("Lands you control don't untap
/// during your next untap step") through public actions. Tapping a land for
/// mana is the public payment; playing a land after resolution and tapping
/// it is the later entrant. The caster's lands — original and later entrant
/// alike — skip exactly the caster's first untap step; the opponent's untap
/// leaves the restriction in place; the caster's second untap proceeds.
#[test]
fn rhonas_last_stand_skips_only_casters_next_untap_including_later_entrant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest1 = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let forest2 = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let forest3 = scenario.add_real_card(P0, "Forest", Zone::Hand, db());
    let rhonas = scenario.add_real_card(P0, "Rhonas's Last Stand", Zone::Hand, db());
    scenario.with_library_top(P0, &["Island"; 8]);
    scenario.with_library_top(P1, &["Island"; 8]);
    scenario.with_mana_pool(P0, mana(&[ManaType::Green, ManaType::Green], false));
    let mut runner = build(scenario);
    let restriction_live = |runner: &GameRunner| {
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|e| e.source_id == rhonas)
    };
    let tapped = |runner: &GameRunner, id: ObjectId| runner.state().objects[&id].tapped;

    // Pay {G}{G} by tapping two lands through their mana abilities.
    runner.activate(forest1, 0).resolve();
    runner.activate(forest2, 0).resolve();
    assert!(
        tapped(&runner, forest1) && tapped(&runner, forest2),
        "premise: tapped to pay"
    );

    runner.cast(rhonas).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&rhonas].zone,
        Zone::Graveyard,
        "premise: Rhonas's Last Stand resolved"
    );
    assert!(
        restriction_live(&runner),
        "premise: untap restriction installed"
    );

    // A land that enters AFTER resolution and is tapped before the caster's
    // next untap step is covered by the same restriction.
    let card_id = runner.state().objects[&forest3].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest3,
            card_id,
        })
        .expect("the later land is playable");
    runner.activate(forest3, 0).resolve();
    assert!(tapped(&runner, forest3), "premise: later entrant tapped");

    // P1's turn: P1's untap step happens before P1's main phase and must
    // leave the caster's restriction in place.
    advance_to_main_of(&mut runner, P1);
    assert!(
        restriction_live(&runner),
        "opponent's untap must not retire the caster's restriction"
    );
    assert!(
        tapped(&runner, forest1),
        "caster's untap has not happened yet"
    );

    // The caster's FIRST untap step happens before P0's next main phase:
    // all three lands skip it, and the restriction is spent.
    advance_to_main_of(&mut runner, P0);
    for id in [forest1, forest2, forest3] {
        assert!(
            tapped(&runner, id),
            "land {id:?} must skip the caster's first untap step"
        );
    }
    assert!(
        !restriction_live(&runner),
        "restriction must expire at the caster's untap step (CR 611.2a); live TCEs: {:?}",
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .map(|e| (
                e.source_id,
                e.controller,
                e.duration.clone(),
                e.affected.clone()
            ))
            .collect::<Vec<_>>()
    );

    // Through the opponent's next turn (P0's lands stay tapped — not their
    // untap step) to the caster's SECOND untap step: every land untaps.
    advance_to_main_of(&mut runner, P1);
    assert!(
        tapped(&runner, forest1),
        "caster's lands stay tapped through the opponent's turn"
    );
    advance_to_main_of(&mut runner, P0);
    for id in [forest1, forest2, forest3] {
        assert!(
            !tapped(&runner, id),
            "land {id:?} must untap at the caster's second untap step"
        );
    }
}

#[test]
fn stolen_rhonas_last_stand_restricts_new_controller_not_owner() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rhonas = scenario.add_real_card(P0, "Rhonas's Last Stand", Zone::Hand, db());
    let snatch = scenario.add_real_card(P1, "Aethersnatch", Zone::Hand, db());
    let island1 = scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    let island2 = scenario.add_real_card(P1, "Island", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    scenario.with_library_top(P0, &["Island"; 8]);
    scenario.with_library_top(P1, &["Island"; 8]);
    scenario.with_mana_pool(P0, mana(&[ManaType::Green, ManaType::Green], false));
    scenario.with_mana_pool(
        P1,
        mana(
            &[
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Blue,
            ],
            false,
        ),
    );
    let mut runner = build(scenario);
    // Tapped lands ready to be (or not be) restricted. Setup only — the
    // restriction itself is exercised entirely through cast/turn actions.
    for id in [island1, island2, forest] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    let restriction_live = |runner: &GameRunner| {
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|e| e.source_id == rhonas)
    };
    let tapped = |runner: &GameRunner, id: ObjectId| runner.state().objects[&id].tapped;

    // P0 casts Rhonas's Last Stand; P1 steals it in response.
    runner.cast(rhonas).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority to P1");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    let theft = runner
        .cast(snatch)
        .target_object(rhonas)
        .commit()
        .stop_at_optional()
        .try_resolve()
        .expect("resolve Aethersnatch up to its optional new-targets choice");
    assert!(matches!(
        theft.final_waiting_for(),
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline choosing new targets (Rhonas's Last Stand has none)");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only the stolen Rhonas's Last Stand remains on the stack"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        (
            runner.state().objects[&rhonas].zone,
            runner.state().objects[&rhonas].owner
        ),
        (Zone::Graveyard, P0),
        "the resolving sorcery goes to its owner's graveyard (CR 608.2n)"
    );
    assert!(
        restriction_live(&runner),
        "premise: untap restriction installed under the new controller"
    );

    // P1's first untap step happens before P1's main phase: P1's lands SKIP
    // it (the old live-source-controller binding read P0 from the owner's
    // graveyard card and let them untap here), and the restriction is spent.
    advance_to_main_of(&mut runner, P1);
    assert!(
        tapped(&runner, island1) && tapped(&runner, island2),
        "new controller's lands must skip their first untap step"
    );
    assert!(
        !restriction_live(&runner),
        "restriction must expire at the new controller's untap step; live TCEs: {:?}",
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .map(|e| (
                e.source_id,
                e.controller,
                e.duration.clone(),
                e.affected.clone()
            ))
            .collect::<Vec<_>>()
    );
    assert!(tapped(&runner, forest), "P0's untap has not happened yet");

    // P0's next untap step: the original caster's land is unaffected and
    // untaps normally; P1's lands stay tapped until their own untap step.
    advance_to_main_of(&mut runner, P0);
    assert!(
        !tapped(&runner, forest),
        "original caster's land must untap normally"
    );
    assert!(
        tapped(&runner, island1),
        "P1's lands stay tapped until P1's next untap"
    );

    // P1's SECOND untap step: the islands untap normally.
    advance_to_main_of(&mut runner, P1);
    assert!(
        !tapped(&runner, island1) && !tapped(&runner, island2),
        "new controller's lands untap at their second untap step"
    );
}
