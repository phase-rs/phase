//! Flourishing Grapple (FRA) — "Target creature or planeswalker an opponent
//! controls that's red or white loses all abilities until end of turn. Target
//! creature you control deals damage equal to its power to that permanent."
//!
//! CR 608.2c: the second sentence's "that permanent" refers back to the first
//! sentence's declared target, while the second sentence declares its own
//! creature as the damage source. The parser must bind the damage recipient to
//! the first declared target slot (slot 0), not to the triggering source or to
//! the damage-source creature.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FLOURISHING_GRAPPLE_ORACLE: &str = "Target creature or planeswalker an opponent controls that's red or white loses all abilities until end of turn. Target creature you control deals damage equal to its power to that permanent.";

const SERRA_ANGEL_ORACLE: &str = "Flying\nVigilance";

const CHANDRA_TORCH_OF_DEFIANCE_ORACLE: &str = "[+1]: Exile the top card of your library. You may cast that card. If you don't, Chandra deals 2 damage to each opponent.\n[+1]: Add {R}{R}.\n[\u{2212}3]: Chandra deals 4 damage to target creature.\n[\u{2212}7]: You get an emblem with \"Whenever you cast a spell, this emblem deals 5 damage to any target.\"";

/// CR 120.1 + CR 120.3 + CR 608.2c: a white creature target loses its abilities
/// and takes damage equal to the power of the chosen creature you control; the
/// damage-source creature takes no damage.
#[test]
fn flourishing_grapple_strips_abilities_and_deals_creature_power_to_first_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Flourishing Grapple", true, FLOURISHING_GRAPPLE_ORACLE)
        .id();
    let damage_source = scenario
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .id();
    let first_target = scenario
        .add_creature_from_oracle(P1, "Serra Angel", 4, 4, SERRA_ANGEL_ORACLE)
        .with_color(vec![ManaColor::White])
        .id();

    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&first_target].has_keyword(&Keyword::Flying)
            && runner.state().objects[&first_target].has_keyword(&Keyword::Vigilance),
        "precondition: Serra Angel starts with flying and vigilance"
    );

    let outcome = runner
        .cast(spell)
        .target_objects(&[first_target, damage_source])
        .resolve();

    let target = &outcome.state().objects[&first_target];
    assert!(
        !target.has_keyword(&Keyword::Flying) && !target.has_keyword(&Keyword::Vigilance),
        "the first target must lose all abilities until end of turn; waiting_for={:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        target.damage_marked(Reader::Outside),
        2,
        "the chosen 2/2 must deal its power to the first target"
    );
    assert_eq!(
        outcome.state().objects[&damage_source].damage_marked(Reader::Outside),
        0,
        "the damage-source creature must not damage itself"
    );
    outcome.assert_zone(&[first_target, damage_source], Zone::Battlefield);
}

/// CR 120.3c + CR 608.2c: the same back-reference works for the
/// red planeswalker branch of the first target; damage removes loyalty
/// counters from that planeswalker, never from the damage-source creature.
#[test]
fn flourishing_grapple_damages_a_red_planeswalker_first_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Flourishing Grapple", true, FLOURISHING_GRAPPLE_ORACLE)
        .id();
    let damage_source = scenario
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .id();
    let first_target = scenario
        .add_planeswalker_from_oracle(
            P1,
            "Chandra, Torch of Defiance",
            "Chandra",
            4,
            CHANDRA_TORCH_OF_DEFIANCE_ORACLE,
        )
        .with_color(vec![ManaColor::Red])
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(spell)
        .target_objects(&[first_target, damage_source])
        .resolve();

    assert_eq!(
        outcome.state().objects[&first_target].loyalty(Reader::Outside),
        Some(2),
        "the chosen 2/2 must deal 2 damage to the red planeswalker, removing two loyalty counters"
    );
    assert_eq!(
        outcome.state().objects[&damage_source].damage_marked(Reader::Outside),
        0,
        "the damage-source creature must not damage itself"
    );
    outcome.assert_zone(&[first_target, damage_source], Zone::Battlefield);
}
