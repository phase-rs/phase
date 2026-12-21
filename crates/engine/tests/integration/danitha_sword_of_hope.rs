//! CR 601.2 + CR 603.2: disjunctive spell-cast triggers. Danitha, Sword of
//! Hope draws for casting an Equipment spell or a spell that targets a
//! creature you control, at most once each turn across both disjuncts.
//! Runescale Stormbrood gets +2/+0 for a noncreature spell or a Dragon spell.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const DANITHA_SWORD_OF_HOPE_ORACLE: &str = "First strike\nWhenever you cast an Equipment spell or a spell that targets a creature you control, draw a card. This ability triggers only once each turn.";

const RUNESCALE_STORMBROOD_ORACLE: &str = "Flying\nWhenever you cast a noncreature spell or a Dragon spell, this creature gets +2/+0 until end of turn.";

fn mana(red: usize, blue: usize) -> Vec<ManaUnit> {
    (0..red)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .chain((0..blue).map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])))
        .collect()
}

fn danitha_scenario(library: &[&str], mana_pool: Vec<ManaUnit>) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P0,
        "Danitha, Sword of Hope",
        2,
        2,
        DANITHA_SWORD_OF_HOPE_ORACLE,
    );
    scenario.with_mana_pool(P0, mana_pool);
    scenario.with_library_top(P0, library);
    scenario
}

/// First positive leg + CR 603.2: casting an Equipment spell draws a card,
/// and a second qualifying cast in the same turn does not trigger again.
#[test]
fn equipment_spell_triggers_and_consumes_the_once_per_turn_limit() {
    let db = shared_card_db().expect("integration fixture contains the real test cards");
    let mut scenario = danitha_scenario(&["P0 Library A", "P0 Library B"], mana(4, 0));
    let bonesplitter_one = scenario.add_real_card(P0, "Bonesplitter", Zone::Hand, db);
    let bonesplitter_two = scenario.add_real_card(P0, "Bonesplitter", Zone::Hand, db);
    let mut runner = scenario.build();

    let first = runner.cast(bonesplitter_one).resolve();
    first.assert_hand_drawn(P0, 1);
    assert!(
        matches!(
            first.final_waiting_for(),
            WaitingFor::Priority { player: P0 }
        ),
        "the first Equipment cast and trigger should finish at P0 priority, got {:?}",
        first.final_waiting_for()
    );

    let second = runner.cast(bonesplitter_two).resolve();
    second.assert_hand_drawn(P0, 0);
    assert_eq!(
        second.state().objects[&bonesplitter_two].zone,
        Zone::Battlefield,
        "the second Equipment spell must resolve so the zero-draw assertion is not vacuous"
    );
}

/// Second positive leg + CR 603.2: a spell targeting a creature you control
/// draws a card, and the limit is shared with the Equipment spell leg.
#[test]
fn spell_targeting_creature_you_control_triggers_and_shares_the_turn_limit() {
    let db = shared_card_db().expect("integration fixture contains the real test cards");
    let mut scenario = danitha_scenario(&["P0 Library A", "P0 Library B"], mana(5, 0));
    let own_creature = scenario.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let own_shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let bonesplitter = scenario.add_real_card(P0, "Bonesplitter", Zone::Hand, db);
    let mut runner = scenario.build();

    let first = runner.cast(own_shock).target_object(own_creature).resolve();
    first.assert_hand_drawn(P0, 1);
    assert!(
        matches!(
            first.final_waiting_for(),
            WaitingFor::Priority { player: P0 }
        ),
        "the targeted cast and trigger should finish at P0 priority, got {:?}",
        first.final_waiting_for()
    );

    let second = runner.cast(bonesplitter).resolve();
    second.assert_hand_drawn(P0, 0);
    assert_eq!(
        second.state().objects[&bonesplitter].zone,
        Zone::Battlefield,
        "the shared-limit Equipment spell must resolve so the zero-draw assertion is not vacuous"
    );
}

/// Negative reach guards: neither a spell targeting an opponent's creature
/// nor a non-targeting, non-Equipment spell triggers Danitha.
#[test]
fn nonqualifying_spells_do_not_trigger_danitha() {
    let db = shared_card_db().expect("integration fixture contains the real test cards");
    let mut scenario = danitha_scenario(
        &[
            "P0 Library A",
            "P0 Library B",
            "P0 Library C",
            "P0 Library D",
        ],
        mana(4, 2),
    );
    let opponent_creature = scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    let own_creature = scenario.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let opponent_shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Hand, db);
    let qualifying_shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let mut runner = scenario.build();

    let targeted_opponent = runner
        .cast(opponent_shock)
        .target_object(opponent_creature)
        .resolve();
    targeted_opponent.assert_hand_drawn(P0, 0);
    assert_eq!(
        targeted_opponent.state().objects[&opponent_creature].damage_marked(Reader::Outside),
        2,
        "the Shock must resolve so the zero-draw assertion is not vacuous"
    );

    let non_targeting = runner.cast(divination).resolve();
    non_targeting.assert_hand_drawn(P0, 2);

    // Positive reach guard: after the two negative casts Danitha's trigger is
    // still live and draws exactly one card for a spell targeting our creature.
    let qualifying = runner
        .cast(qualifying_shock)
        .target_object(own_creature)
        .resolve();
    qualifying.assert_hand_drawn(P0, 1);
    assert_eq!(
        qualifying.state().objects[&own_creature].damage_marked(Reader::Outside),
        2,
        "the qualifying Shock must resolve"
    );
}

/// CR 601.2: Runescale Stormbrood's cast trigger adds +2/+0 for both a Dragon
/// spell (Shivan Dragon, a creature spell) and a noncreature spell
/// (Divination), and does not trigger for a non-Dragon creature spell
/// (Hill Giant).
#[test]
fn runescale_stormbrood_triggers_for_dragon_and_noncreature_spells() {
    let db = shared_card_db().expect("integration fixture contains the real test cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let runescale = scenario
        .add_creature_from_oracle(
            P0,
            "Runescale Stormbrood",
            2,
            4,
            RUNESCALE_STORMBROOD_ORACLE,
        )
        .id();
    let shivan_dragon = scenario.add_real_card(P0, "Shivan Dragon", Zone::Hand, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Hand, db);
    let hill_giant = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(15, 4));
    scenario.with_library_top(
        P0,
        &[
            "P0 Library A",
            "P0 Library B",
            "P0 Library C",
            "P0 Library D",
        ],
    );
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&runescale].power(Reader::Outside),
        Some(2)
    );

    let dragon_cast = runner.cast(shivan_dragon).resolve();
    assert_eq!(
        dragon_cast.state().objects[&runescale].power(Reader::Outside),
        Some(4),
        "Shivan Dragon is a Dragon spell and must pump Runescale by +2/+0"
    );
    assert_eq!(
        dragon_cast.state().objects[&shivan_dragon].zone,
        Zone::Battlefield,
        "Shivan Dragon must resolve"
    );

    let noncreature_cast = runner.cast(divination).resolve();
    assert_eq!(
        noncreature_cast.state().objects[&runescale].power(Reader::Outside),
        Some(6),
        "Divination is a noncreature spell and must add another +2/+0"
    );
    noncreature_cast.assert_hand_drawn(P0, 2);

    let non_dragon_creature_cast = runner.cast(hill_giant).resolve();
    assert_eq!(
        non_dragon_creature_cast.state().objects[&runescale].power(Reader::Outside),
        Some(6),
        "Hill Giant is a non-Dragon creature spell and must not pump Runescale"
    );
    assert_eq!(
        non_dragon_creature_cast.state().objects[&hill_giant].zone,
        Zone::Battlefield,
        "Hill Giant must resolve so the unchanged-power assertion is not vacuous"
    );
}
