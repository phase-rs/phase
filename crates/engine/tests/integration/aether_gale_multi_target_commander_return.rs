//! CR 903.9b + CR 616.1 + CR 608.2c: Aether Gale returns all six targets even
//! when a target is a commander whose owner is offered the hand-or-command-zone
//! replacement choice.
//!
//! Reported from a 4-player Commander game: Aether Gale was cast with six legal
//! nonland-permanent targets, one of them a commander. The resolver returned on
//! the first target's replacement pause and abandoned every remaining target, so
//! the spell appeared to do nothing.

use engine::game::morph::apply_face_down_creature_characteristics;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::FaceDownProfile;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const AETHER_GALE: &str = "Return six target nonland permanents to their owners' hands.";

#[test]
fn aether_gale_returns_every_target_after_commander_replacement_choices() {
    let p2 = PlayerId(2);
    let p3 = PlayerId(3);
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Aether Gale", false, AETHER_GALE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }

    // Two commanders and four ordinary nonland permanents, matching the
    // reported board where the first target was a commander.
    let commander_a = scenario
        .add_creature(P1, "Commander A", 2, 2)
        .commander()
        .id();
    let commander_b = scenario
        .add_creature(p2, "Commander B", 2, 2)
        .commander()
        .id();
    let ordinary = scenario.add_creature(p3, "Ordinary Creature", 2, 2).id();
    let face_down = scenario.add_creature(p3, "Face-down Bear", 2, 2).id();
    let artifact = scenario
        .add_artifact_from_oracle(P1, "Bounce Artifact", "")
        .id();
    let enchantment = scenario
        .add_enchantment_from_oracle(p3, "Bounce Enchantment", "")
        .id();
    let untargeted_land = scenario.add_basic_land(P1, ManaColor::Green);

    for player in [P0, P1, p2, p3] {
        scenario.with_library_top(player, &["Filler", "Filler"]);
    }
    let mut runner = scenario.build();
    {
        let obj = runner.state_mut().objects.get_mut(&face_down).unwrap();
        apply_face_down_creature_characteristics(obj, &FaceDownProfile::vanilla_2_2());
    }

    let targets = [
        commander_a,
        commander_b,
        ordinary,
        face_down,
        artifact,
        enchantment,
    ];
    runner.cast(spell).target_objects(&targets).resolve();

    // Answer both CR 903.9b choices (one per commander target): send the first
    // to the command zone and the second to its owner's hand.
    let mut saw_commander_choice = [false; 2];
    for _ in 0..4 {
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            break;
        };
        let (commander, choose_command_zone) =
            if candidates.iter().any(|c| c.source_id == commander_a) {
                (commander_a, true)
            } else {
                (commander_b, false)
            };
        let wanted = if choose_command_zone {
            "command zone"
        } else {
            "hand"
        };
        let index = candidates
            .iter()
            .position(|c| c.description.to_ascii_lowercase().contains(wanted))
            .unwrap_or_else(|| panic!("expected a {wanted:?} candidate, got {candidates:?}"));
        if commander == commander_a {
            saw_commander_choice[0] = true;
        } else {
            saw_commander_choice[1] = true;
        }
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("commander hand-or-command-zone choice must be accepted");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. } | WaitingFor::Priority { .. }
            ),
            "unexpected prompt after commander choice: {:?}",
            runner.state().waiting_for
        );
    }
    assert_eq!(
        saw_commander_choice,
        [true, true],
        "both commander targets must get their CR 903.9b choice"
    );
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&commander_a].zone,
        Zone::Command,
        "commander A chose the command zone"
    );
    for id in [commander_b, ordinary, face_down, artifact, enchantment] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Hand,
            "{id:?} must be returned to hand (not abandoned after a replacement pause)"
        );
    }
    assert_eq!(
        runner.state().objects[&untargeted_land].zone,
        Zone::Battlefield,
        "untargeted land stays on the battlefield"
    );
}
