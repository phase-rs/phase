//! Radiance pumps from MTGJSON: Wojek Siren names both groups in one sentence;
//! Rally the Righteous refers back to the creatures named by its untap instruction.
//!
//! CR references (verified against docs/MagicCompRules.txt):
//!   - CR 207.2c: Radiance is an ability word with no rules meaning.
//!   - CR 608.2c: "those creatures" names the objects the first sentence
//!     affected.
//!   - CR 611.2a: a resolving spell's continuous effect lasts until end of turn.

use engine::game::casting;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, CastOutcome, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const RALLY: &str = "Radiance — Untap target creature and each other creature that shares a color with it. Those creatures get +2/+0 until end of turn.";
const WOJEK_SIREN: &str = "Radiance — Target creature and each other creature that shares a color with it get +1/+1 until end of turn.";

fn wojek_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Wojek Siren", true, WOJEK_SIREN)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        })
        .with_color(vec![ManaColor::White])
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::White,
            ObjectId(9_999),
            false,
            vec![],
        )],
    );
    (scenario, spell)
}

fn assert_sole_target(committed: &CastCommit<'_>, target: ObjectId) {
    // CR 115.1a + CR 601.2c: only the first creature is chosen at announcement.
    let stack = &committed.state().stack;
    assert_eq!(stack.len(), 1, "expected only Wojek Siren on the stack");
    let ability = stack[0].ability().expect("spell ability");
    assert_eq!(ability.targets, [TargetRef::Object(target)]);
}

fn assert_finished(outcome: &CastOutcome, spells: &[ObjectId]) {
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    // CR 608.2n / CR 608.2b: these instants go to the graveyard on resolution
    // or if all their targets have become illegal.
    outcome.assert_zone(spells, Zone::Graveyard);
}

#[test]
fn wojek_siren_fixes_color_sharers_at_resolution_until_cleanup() {
    let (mut scenario, spell) = wojek_scenario();
    let target = scenario
        .add_creature(P1, "Target", 1, 1)
        .with_color(vec![ManaColor::Blue])
        .id();
    let red = scenario
        .add_creature(P0, "Red", 1, 1)
        .with_color(vec![ManaColor::Red])
        .id();
    let scout = scenario
        .add_creature(P1, "Gladecover Scout", 1, 1)
        .from_oracle_text_with_keywords(
            &["Hexproof"],
            "Hexproof (This creature can't be the target of spells or abilities your opponents control.)",
        )
        .with_color(vec![ManaColor::Green])
        .id();
    let both = scenario
        .add_creature(P1, "Both", 1, 1)
        .with_color(vec![ManaColor::Red, ManaColor::Green])
        .id();
    let bridge = scenario
        .add_creature(P0, "Bridge", 1, 1)
        .with_color(vec![ManaColor::Red, ManaColor::White])
        .id();
    let blue = scenario
        .add_creature(P1, "Blue", 1, 1)
        .with_color(vec![ManaColor::Blue])
        .id();
    let namesake = scenario
        .add_creature(P1, "Target", 1, 1)
        .with_color(vec![ManaColor::White])
        .id();
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;
    let mut committed = runner.cast(spell).target_object(target).commit();
    assert_sole_target(&committed, target);
    // CR 115.10a + CR 702.11b: our spell can't target the opponent's Scout but can affect it.
    assert!(committed.state().objects[&scout].has_keyword(&Keyword::Hexproof));

    // CR 105.3 + CR 608.2h: change the fixture's colors, not the announced object.
    // Only its colors when the spell resolves determine who shares a color.
    let change_colors = |state: &mut GameState, colors: Vec<ManaColor>| {
        let creature = state.objects.get_mut(&target).unwrap();
        creature.base_color = colors.clone();
        creature.color = colors;
    };
    assert_eq!(committed.state().objects[&target].color, [ManaColor::Blue]);
    change_colors(
        committed.state_mut(),
        vec![ManaColor::Red, ManaColor::Green],
    );
    let outcome = committed.resolve();
    assert_finished(&outcome, &[spell]);

    // CR 105.2 + CR 608.2c + CR 613.4c: either color suffices, both still give
    // just +1/+1. The bridge shares red, but doesn't extend the bonus to white.
    let boosted = [target, red, scout, both, bridge];
    let untouched = [blue, namesake];
    let check_population = |state: &GameState| {
        for (ids, expected) in [(boosted.as_slice(), 2), (untouched.as_slice(), 1)] {
            for id in ids {
                let obj = &state.objects[id];
                assert_eq!(
                    (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
                    (Some(expected), Some(expected)),
                    "{id:?} during {:?}",
                    state.phase
                );
            }
        }
    };
    check_population(outcome.state());

    // CR 611.2c: changing colors again cannot change this effect's recipients.
    change_colors(runner.state_mut(), vec![ManaColor::Blue]);
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().objects[&target].color, [ManaColor::Blue]);
    check_population(runner.state());

    // CR 611.2a + CR 514.2: "until end of turn" expires during cleanup.
    runner.advance_to_upkeep();
    let state = runner.state();
    assert!(state.turn_number > turn);
    assert_eq!(state.phase, Phase::Upkeep);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    for id in boosted.into_iter().chain(untouched) {
        let obj = &state.objects[&id];
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(1), Some(1)),
            "{id:?}"
        );
    }
}

#[test]
fn wojek_siren_colorless_target_gets_the_only_bonus() {
    let (mut scenario, spell) = wojek_scenario();
    let target = scenario.add_creature(P0, "Colorless Target", 1, 1).id();
    let other = scenario.add_creature(P1, "Colorless Other", 1, 1).id();
    let white = scenario
        .add_creature(P1, "White", 1, 1)
        .with_color(vec![ManaColor::White])
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_object(target).resolve();
    assert_finished(&outcome, &[spell]);
    // CR 115.1a + CR 105.2c: a colorless creature is legal but shares no color, even with another.
    assert_eq!(outcome.power_toughness(target), (2, 2));
    assert_eq!(outcome.power_toughness(other), (1, 1));
    assert_eq!(outcome.power_toughness(white), (1, 1));
}

#[test]
fn wojek_siren_requires_a_legal_target_to_cast_and_to_pump_others() {
    // CR 601.2c + CR 601.2e: mana alone isn't enough without a creature to target.
    let (empty, spell) = wojek_scenario();
    assert!(!casting::can_cast_object_now(
        empty.build().state(),
        P0,
        spell
    ));

    for respond in [false, true] {
        let (mut scenario, spell) = wojek_scenario();
        let target = scenario
            .add_creature(P1, "Target", 1, 1)
            .with_color(vec![ManaColor::Green])
            .id();
        let peer = scenario
            .add_creature(P0, "Peer", 1, 1)
            .with_color(vec![ManaColor::Green])
            .id();
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Unsummon",
                true,
                "Return target creature to its owner's hand.",
            )
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 0,
            })
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(
                ManaType::Blue,
                ObjectId(9_998),
                false,
                vec![],
            )],
        );
        let mut runner = scenario.build();
        assert!(casting::can_cast_object_now(runner.state(), P0, spell));
        let mut committed = runner.cast(spell).target_object(target).commit();
        assert_sole_target(&committed, target);
        if respond {
            committed.cast(unsummon).target_object(target).commit();
        }
        let outcome = committed.resolve();
        // CR 608.2b: losing the only target stops the whole spell, including the mass pump.
        if respond {
            assert_finished(&outcome, &[spell, unsummon]);
            outcome.assert_zone(&[target], Zone::Hand);
            assert_eq!(outcome.power_toughness(peer), (1, 1));
        } else {
            assert_finished(&outcome, &[spell]);
            assert_eq!(outcome.power_toughness(target), (2, 2));
            assert_eq!(outcome.power_toughness(peer), (2, 2));
        }
    }
}

#[test]
fn rally_pumps_target_and_every_color_sharing_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let red_target = scenario.add_creature(P1, "Red Target", 1, 3).id();
    let red_other = scenario.add_creature(P1, "Red Other", 1, 3).id();
    let red_white_other = scenario.add_creature(P0, "Red White Other", 1, 3).id();
    let blue_other = scenario.add_creature(P1, "Blue Other", 1, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Rally the Righteous", true, RALLY)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(9_999), false, vec![]); 4],
    );
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        for (id, colors) in [
            (red_target, vec![ManaColor::Red]),
            (red_other, vec![ManaColor::Red]),
            (red_white_other, vec![ManaColor::Red, ManaColor::White]),
            (blue_other, vec![ManaColor::Blue]),
        ] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.color = colors;
            obj.tapped = true;
        }
    }

    let outcome = runner.cast(spell).target_objects(&[red_target]).resolve();

    for id in [red_target, red_other, red_white_other] {
        assert!(!outcome.is_tapped(id), "{id:?} must be untapped");
        assert_eq!(
            outcome.power_toughness(id),
            (3, 3),
            "{id:?} shares a color with the target and gets +2/+0"
        );
    }
    assert!(outcome.is_tapped(blue_other), "blue creature is untouched");
    assert_eq!(
        outcome.power_toughness(blue_other),
        (1, 3),
        "a creature sharing no color gets no bonus"
    );
}
