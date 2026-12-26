//! CR 205.2a + CR 205.3m (#11992): a positive relative clause whose legs mix a
//! card type and a subtype restricts the head noun to objects matching any leg.
//!
//! Paladin Danse, Steel Maverick: "Exile Paladin Danse: Each creature you
//! control that's an artifact or Human gains indestructible until end of turn."
//! Ruling: "The set of creatures affected by Paladin Danse's last ability is
//! determined as the ability resolves. Artifact creatures and Human creatures
//! you begin to control later in the turn and permanents you control that
//! become artifact creatures or Human creatures later in the turn won't gain
//! indestructible." (CR 611.2c)
//!
//! Enduring Friendship: "Whenever you cast an instant or sorcery spell,
//! creatures you control that are Otters and/or enchantments get +1/+1 until
//! end of turn." (CR 603.2 + CR 613.4c)
//!
//! The typed-phrase parser kept only the first leg of each clause (Paladin
//! Danse: artifact creatures only) or dropped the clause (Enduring Friendship:
//! a single-target pump), so a creature matching only the subtype or only the
//! later leg went unaffected.
//!
//! On Wings of Gold (#7350): "Creatures you control that are Zombies and/or
//! tokens get +1/+1 and have flying." (CR 111.1 + CR 205.3m + CR 611.3a) The
//! static dropped the whole clause and pumped every creature you control.

use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const PALADIN_DANSE: &str = "Vigilance, lifelink\nExile Paladin Danse: Each creature you control that's an artifact or Human gains indestructible until end of turn.";

const ENDURING_FRIENDSHIP: &str = "Double team\nWhenever you cast an instant or sorcery spell, creatures you control that are Otters and/or enchantments get +1/+1 until end of turn.\nWhen Enduring Friendship dies, if it was a creature, return it to the battlefield under its owner's control. It's an enchantment. (It's not a creature.)";

const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";

const ON_WINGS_OF_GOLD: &str = "Creatures you control that are Zombies and/or tokens get +1/+1 and have flying.\nWhenever one or more cards leave your graveyard, create a 1/1 white Zombie creature token.";

fn indestructible(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].has_keyword(&Keyword::Indestructible)
}

fn floating(color: ManaType) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(0), false, vec![])]
}

/// CR 702.12b + CR 205.3m: Paladin Danse grants indestructible to each
/// creature its controller controls that is an artifact or a Human, and
/// CR 611.2c fixes that set as the ability resolves.
#[test]
fn paladin_danse_grants_indestructible_to_artifact_or_human_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, floating(ManaType::White));
    let paladin = {
        let mut card = scenario.add_creature(P0, "Paladin Danse, Steel Maverick", 3, 3);
        card.as_artifact_creature()
            .with_subtypes(vec!["Synth", "Knight"])
            .from_oracle_text_with_keywords(&["Vigilance", "Lifelink"], PALADIN_DANSE);
        card.id()
    };
    let human = scenario
        .add_creature(P0, "Human Soldier", 2, 2)
        .with_subtypes(vec!["Human", "Soldier"])
        .id();
    let artifact_creature = scenario
        .add_creature(P0, "Construct", 1, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .id();
    let bear = scenario
        .add_creature(P0, "Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let opponent_human = scenario
        .add_creature(P1, "Opposing Human", 2, 2)
        .with_subtypes(vec!["Human"])
        .id();
    // CR 109.5: "you control" reads control, not ownership.
    let borrowed_human = scenario
        .add_creature(P1, "Borrowed Human", 2, 2)
        .with_subtypes(vec!["Human"])
        .controlled_by(P0)
        .id();
    let lent_human = scenario
        .add_creature(P0, "Lent Human", 2, 2)
        .with_subtypes(vec!["Human"])
        .controlled_by(P1)
        .id();
    let late_human = scenario
        .add_creature_to_hand(P0, "Late Human", 2, 1)
        .with_subtypes(vec!["Human", "Soldier"])
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let mut runner = scenario.build();

    let outcome = runner.activate(paladin, 0).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_stack_size(0);
    outcome.assert_zone(&[paladin], Zone::Exile);

    assert!(
        indestructible(&runner, artifact_creature),
        "reach-guard: an artifact creature matches the first leg"
    );
    assert!(
        indestructible(&runner, human),
        "a non-artifact Human matches the Human leg"
    );
    assert!(
        indestructible(&runner, borrowed_human),
        "a Human P0 controls but does not own is affected"
    );
    assert!(!indestructible(&runner, bear), "a Bear matches neither leg");
    assert!(
        !indestructible(&runner, opponent_human),
        "an opponent's Human is not a creature you control"
    );
    assert!(
        !indestructible(&runner, lent_human),
        "a Human P0 owns but P1 controls is not affected"
    );

    // CR 611.2c: a Human that P0 begins to control afterwards is not affected.
    let outcome = runner.cast(late_human).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_stack_size(0);
    outcome.assert_zone(&[late_human], Zone::Battlefield);
    outcome.assert_controls(P0, late_human);
    assert!(
        !indestructible(&runner, late_human),
        "the affected set was fixed when the ability resolved"
    );
}

/// CR 603.2 + CR 613.4c: casting an instant triggers Enduring Friendship,
/// which pumps each creature its controller controls that is an Otter or an
/// enchantment.
#[test]
fn enduring_friendship_pumps_otter_or_enchantment_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, floating(ManaType::Blue));
    let friendship = {
        let mut card = scenario.add_creature(P0, "Enduring Friendship", 2, 2);
        card.as_enchantment()
            .as_creature()
            .with_subtypes(vec!["Otter", "Glimmer"])
            .from_oracle_text_with_keywords(&["Double team"], ENDURING_FRIENDSHIP);
        card.id()
    };
    let otter = scenario
        .add_creature(P0, "Otter", 1, 1)
        .with_subtypes(vec!["Otter"])
        .id();
    let enchantment_creature = {
        let mut card = scenario.add_creature(P0, "Enchantment Spirit", 1, 1);
        card.as_enchantment()
            .as_creature()
            .with_subtypes(vec!["Spirit"]);
        card.id()
    };
    let bear = scenario
        .add_creature(P0, "Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let opponent_otter = scenario
        .add_creature(P1, "Opposing Otter", 1, 1)
        .with_subtypes(vec!["Otter"])
        .id();
    for _ in 0..2 {
        scenario.add_card_to_library_top(P0, "Filler");
    }
    let opt = scenario
        .add_spell_to_hand_from_oracle(P0, "Opt", true, OPT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(opt).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_stack_size(0);

    outcome.assert_power_toughness(otter, 2, 2);
    outcome.assert_power_toughness(enchantment_creature, 2, 2);
    outcome.assert_power_toughness(friendship, 3, 3);
    outcome.assert_power_toughness(bear, 2, 2);
    outcome.assert_power_toughness(opponent_otter, 1, 1);
}

/// CR 111.1 + CR 205.3m + CR 613.1f + CR 613.4c: On Wings of Gold gives +1/+1
/// and flying only to creatures its controller controls that are Zombies,
/// tokens, or both.
#[test]
fn on_wings_of_gold_pumps_only_zombies_and_tokens_you_control() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "On Wings of Gold", ON_WINGS_OF_GOLD);
    let zombie = scenario
        .add_creature(P0, "Zombie", 2, 2)
        .with_subtypes(vec!["Zombie"])
        .id();
    let soldier_token = scenario
        .add_creature(P0, "Soldier Token", 1, 1)
        .with_subtypes(vec!["Soldier"])
        .id();
    let zombie_token = scenario
        .add_creature(P0, "Zombie Token", 1, 1)
        .with_subtypes(vec!["Zombie"])
        .id();
    let bear = scenario
        .add_creature(P0, "Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let opponent_zombie = scenario
        .add_creature(P1, "Opposing Zombie", 2, 2)
        .with_subtypes(vec!["Zombie"])
        .id();
    let opponent_token = scenario
        .add_creature(P1, "Opposing Soldier Token", 1, 1)
        .with_subtypes(vec!["Soldier"])
        .id();
    let mut runner = scenario.build();
    // CR 111.1: flag the token creatures.
    for id in [soldier_token, zombie_token, opponent_token] {
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .expect("object exists")
            .is_token = true;
    }
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());

    let stats = |id: ObjectId| {
        let obj = &runner.state().objects[&id];
        (
            obj.power(Reader::Outside),
            obj.toughness(Reader::Outside),
            obj.has_keyword(&Keyword::Flying),
        )
    };
    assert_eq!(stats(zombie), (Some(3), Some(3), true), "nontoken Zombie");
    assert_eq!(stats(soldier_token), (Some(2), Some(2), true), "token");
    assert_eq!(
        stats(zombie_token),
        (Some(2), Some(2), true),
        "a Zombie token gets one bonus, not two"
    );
    assert_eq!(
        stats(bear),
        (Some(2), Some(2), false),
        "a nontoken non-Zombie matches neither leg"
    );
    assert_eq!(
        stats(opponent_zombie),
        (Some(2), Some(2), false),
        "an opponent's Zombie is not a creature you control"
    );
    assert_eq!(
        stats(opponent_token),
        (Some(1), Some(1), false),
        "an opponent's token is not a creature you control"
    );
}
