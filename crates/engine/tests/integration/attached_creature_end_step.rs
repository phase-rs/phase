//! Source-bound intervening-if conditions on an Aura's attached creature.

use engine::game::effects::attach::attach_to_with_events;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const WEB: &str = "Enchant creature\nEnchanted creature can't attack or block, and its activated abilities can't be activated.\nAt the beginning of the end step, if enchanted creature's power is 4 or greater, destroy this Aura.";
const DOMESTICATION: &str = "Enchant creature\nYou control enchanted creature.\nAt the beginning of your end step, if enchanted creature's power is 4 or greater, sacrifice this Aura.";
const SONG: &str = "Enchant permanent\nEnchanted permanent is a colorless Forest land.";

fn setup(
    name: &str,
    text: &str,
    power: i32,
) -> (GameScenario, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let host = scenario.add_vanilla(P1, power, 5);
    let aura = scenario
        .add_enchantment_from_oracle(P0, name, text)
        .with_subtypes(vec!["Aura"])
        .id();
    let bystander = scenario.add_vanilla(P1, 4, 5);
    let db = crate::support::shared_card_db().expect("card db");
    let flight = db.get_face_by_name("Flight").expect("Flight fixture");
    let other_aura = scenario
        .add_enchantment_from_oracle(
            P1,
            &flight.name,
            flight.oracle_text.as_deref().expect("Flight Oracle text"),
        )
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(flight.mana_cost.clone())
        .id();
    (scenario, aura, host, other_aura, bystander)
}

fn start_end_step(
    scenario: GameScenario,
    aura: ObjectId,
    host: ObjectId,
    other_aura: ObjectId,
    bystander: ObjectId,
    active: PlayerId,
) -> GameRunner {
    let mut runner = scenario.build();
    let mut setup_events = Vec::new();
    assert!(attach_to_with_events(
        runner.state_mut(),
        aura,
        host,
        &mut setup_events
    ));
    assert!(attach_to_with_events(
        runner.state_mut(),
        other_aura,
        bystander,
        &mut setup_events
    ));
    runner.state_mut().active_player = active;
    runner.state_mut().priority_player = active;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: active };
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner
}

/// CR 303.4b + CR 603.4: the trigger condition checks the creature this Aura enchants.
#[test]
fn cz309_end_step_checks_the_auras_own_host() {
    for (name, text, active, own_end_step_only) in [
        ("Arachnus Web", WEB, P1, false),
        ("Domestication", DOMESTICATION, P0, true),
        ("Domestication", DOMESTICATION, P1, true),
    ] {
        for power in [3, 4] {
            let triggers = power == 4 && (!own_end_step_only || active == P0);
            let (scenario, aura, host, other_aura, bystander) = setup(name, text, power);
            let mut runner = start_end_step(scenario, aura, host, other_aura, bystander, active);
            assert_eq!(
                runner.state().stack.len(),
                usize::from(triggers),
                "{name}, power {power}"
            );
            if triggers {
                runner.resolve_top();
            }
            assert!(runner.state().stack.is_empty());
            let expected = if triggers {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            };
            assert_eq!(
                runner.state().objects[&aura].zone,
                expected,
                "{name}, power {power}"
            );
        }
    }
}

/// CR 603.4: power must still satisfy the intervening-if on resolution.
#[test]
fn cz309_end_step_rechecks_host_power_on_resolution() {
    for (name, text) in [("Arachnus Web", WEB), ("Domestication", DOMESTICATION)] {
        let (mut scenario, aura, host, other_aura, bystander) = setup(name, text, 4);
        let shrink = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Disfigure",
                true,
                "Target creature gets -2/-2 until end of turn.",
            )
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let mut runner = start_end_step(scenario, aura, host, other_aura, bystander, P0);
        assert_eq!(runner.state().stack.len(), 1, "{name}");
        runner.cast(shrink).target_object(host).commit();
        runner.resolve_top();
        assert_eq!(
            runner.state().objects[&host].power(Reader::Outside),
            Some(2)
        );
        assert_eq!(
            runner.state().stack.len(),
            1,
            "{name}: original trigger still queued"
        );
        runner.resolve_top();
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            runner.state().objects[&aura].zone,
            Zone::Battlefield,
            "{name}"
        );
    }
}

/// CR 205.1a + CR 704.5p: Song turns the Web into a land and it detaches.
#[test]
fn cz309_web_with_no_host_cannot_check_a_different_auras_host() {
    let (mut scenario, web, host, other_aura, bystander) = setup("Arachnus Web", WEB, 4);
    let db = crate::support::shared_card_db().expect("card db");
    scenario.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, db);
    let song = scenario
        .add_spell_to_hand(P0, "Song of the Dryads", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], SONG)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = start_end_step(scenario, web, host, other_aura, bystander, P0);
    assert_eq!(runner.state().stack.len(), 1);
    runner.cast(song).target_object(web).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the Web's trigger is still queued"
    );
    assert_eq!(runner.state().objects[&song].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&song]
            .attached_to
            .and_then(|host| host.as_object()),
        Some(web)
    );
    assert_eq!(runner.state().objects[&web].attached_to, None);
    assert!(runner.state().objects[&web]
        .card_types
        .core_types
        .contains(&CoreType::Land));
    assert_eq!(
        runner.state().objects[&other_aura]
            .attached_to
            .and_then(|host| host.as_object()),
        Some(bystander)
    );
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&web].zone, Zone::Battlefield);
}
