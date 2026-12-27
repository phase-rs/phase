//! Issue #11603 — The Ur-Sphinx was reported to not count as a Sphinx.
//!
//! Pins the spell filter parsed from its Eminence sentence, "other Sphinx
//! spells", through the casting cost path: a changeling spell is a Sphinx
//! spell, other creature types are not, and The Ur-Sphinx is not "other".

use engine::game::casting::effective_spell_cost;
use engine::game::scenario::{GameScenario, P0};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

const UR_SPHINX: &str = "Eminence — As long as The Ur-Sphinx is in the command zone or on the battlefield, other Sphinx spells you cast cost {1} less to cast.\n\
Flying\n\
Whenever one or more Sphinxes you control attack, each player mills that many cards. For each player, you may cast a card that player milled this way without paying its mana cost.";

/// CR 601.2f + CR 702.73a: from the command zone, Eminence discounts other
/// Sphinx spells, including a changeling spell.
#[test]
fn ur_sphinx_eminence_discounts_other_sphinx_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ur = {
        let mut card = scenario.add_creature(P0, "The Ur-Sphinx", 10, 10);
        card.with_subtypes(vec!["Sphinx", "Avatar"])
            .with_mana_cost(ManaCost::generic(9));
        card.from_oracle_text_with_keywords(&["Flying"], UR_SPHINX);
        card.id()
    };
    scenario.with_commander(ur);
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

    let mut runner = scenario.build();
    runner.state_mut().format_config.command_zone = true;
    // CR 205.3m: deck loading fills this; Changeling is every type in it.
    runner.state_mut().all_creature_types =
        vec!["Bear".into(), "Shapeshifter".into(), "Sphinx".into()];

    let cost = |spell| effective_spell_cost(runner.state(), P0, spell).expect("spell has a cost");
    assert_eq!(cost(sphinx), ManaCost::generic(2));
    assert_eq!(cost(changeling), ManaCost::generic(2));
    assert_eq!(cost(bear), ManaCost::generic(3));
    assert_eq!(cost(ur), ManaCost::generic(9));
}
