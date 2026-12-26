//! Issue #11603 — The Ur-Sphinx was reported to not count as a Sphinx.
//!
//! These pin the two places the card's text reads "Sphinx": its attack trigger
//! counts itself, and its Eminence discount reaches other Sphinx spells (and
//! only those) from both the command zone and the battlefield. The attack
//! trigger's "you may cast ..." sentence is not covered: it is unimplemented.

use engine::game::casting::{can_cast_object_now, effective_spell_cost};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use super::rules::run_combat;

const UR_SPHINX: &str = "Eminence — As long as The Ur-Sphinx is in the command zone or on the battlefield, other Sphinx spells you cast cost {1} less to cast.\n\
Flying\n\
Whenever one or more Sphinxes you control attack, each player mills that many cards. For each player, you may cast a card that player milled this way without paying its mana cost.";

fn add_ur_sphinx(scenario: &mut GameScenario, zone: Zone) -> ObjectId {
    let mut card = match zone {
        Zone::Battlefield => scenario.add_creature(P0, "The Ur-Sphinx", 10, 10),
        _ => scenario.add_creature_to_hand(P0, "The Ur-Sphinx", 10, 10),
    };
    card.with_subtypes(vec!["Sphinx", "Avatar"])
        .with_mana_cost(ManaCost::generic(9));
    card.from_oracle_text_with_keywords(&["Flying"], UR_SPHINX);
    let id = card.id();
    if zone == Zone::Command {
        scenario.with_commander(id);
    }
    id
}

fn generic_cost(runner: &GameRunner, spell: ObjectId) -> ManaCost {
    effective_spell_cost(runner.state(), P0, spell).expect("spell has a cost")
}

/// CR 508.1m + CR 603.2c: "that many" counts the attacking Sphinxes, The
/// Ur-Sphinx included and other creature types excluded.
#[test]
fn ur_sphinx_counts_itself_among_attacking_sphinxes() {
    for other_sphinxes in [0, 1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mut attackers = vec![add_ur_sphinx(&mut scenario, Zone::Battlefield)];
        for _ in 0..other_sphinxes {
            let mut sphinx = scenario.add_creature(P0, "Other Sphinx", 1, 1);
            sphinx.with_subtypes(vec!["Sphinx"]);
            attackers.push(sphinx.id());
        }
        let mut bear = scenario.add_creature(P0, "Bear", 2, 2);
        bear.with_subtypes(vec!["Bear"]);
        attackers.push(bear.id());
        for player in [P0, P1] {
            scenario.with_library_top(player, &["One", "Two", "Three"]);
        }

        let mut runner = scenario.build();
        run_combat(&mut runner, attackers, vec![]);
        runner.advance_until_stack_empty();

        for player in &runner.state().players {
            assert_eq!(
                player.graveyard.len(),
                1 + other_sphinxes,
                "{:?} mills one card per attacking Sphinx",
                player.id
            );
        }
    }
}

/// CR 601.2f + CR 702.73a: Eminence discounts other Sphinx spells, including a
/// changeling spell, from the command zone and from the battlefield.
#[test]
fn ur_sphinx_eminence_discounts_other_sphinx_spells() {
    for zone in [Zone::Command, Zone::Battlefield] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ur = add_ur_sphinx(&mut scenario, zone);
        let mut spell = |name: &str, subtype: &str, keywords: &[&str]| {
            let mut card = scenario.add_creature_to_hand(P0, name, 1, 1);
            card.with_subtypes(vec![subtype])
                .with_mana_cost(ManaCost::generic(3));
            card.from_oracle_text_with_keywords(keywords, &keywords.join(", "));
            card.id()
        };
        let sphinx = spell("Small Sphinx", "Sphinx", &[]);
        let changeling = spell("Shapeshifter", "Shapeshifter", &["Changeling"]);
        let bear = spell("Bear", "Bear", &[]);
        scenario.with_mana_pool(
            P0,
            (0..2)
                .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
                .collect(),
        );

        let mut runner = scenario.build();
        runner.state_mut().format_config.command_zone = true;
        // CR 205.3m: deck loading fills this; Changeling is every type in it.
        runner.state_mut().all_creature_types =
            vec!["Bear".into(), "Shapeshifter".into(), "Sphinx".into()];

        assert_eq!(generic_cost(&runner, sphinx), ManaCost::generic(2));
        assert_eq!(generic_cost(&runner, changeling), ManaCost::generic(2));
        assert_eq!(generic_cost(&runner, bear), ManaCost::generic(3));
        assert!(!can_cast_object_now(runner.state(), P0, bear));
        if zone == Zone::Command {
            // "other": The Ur-Sphinx does not discount itself.
            assert_eq!(generic_cost(&runner, ur), ManaCost::generic(9));
        }

        let outcome = runner.cast(sphinx).resolve();
        assert_eq!(outcome.state().objects[&sphinx].zone, Zone::Battlefield);
    }
}
