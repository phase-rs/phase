//! Flourishing Grapple (FRA) — "Target creature or planeswalker an opponent
//! controls that's red or white loses all abilities until end of turn. Target
//! creature you control deals damage equal to its power to that permanent."
//!
//! CR 608.2c: the second sentence's "that permanent" refers back to the first
//! sentence's declared target, while the second sentence declares its own
//! creature as the damage source. The parser must bind the damage recipient to
//! the first declared target slot (slot 0), not to the triggering source or to
//! the damage-source creature. The same declared-slot recipient class covers
//! Case of the Gateway Express's fixed-amount each-source ETB trigger.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FLOURISHING_GRAPPLE_ORACLE: &str = "Target creature or planeswalker an opponent controls that's red or white loses all abilities until end of turn. Target creature you control deals damage equal to its power to that permanent.";

const CASE_OF_THE_GATEWAY_EXPRESS_ORACLE: &str = "When this Case enters, choose target creature you don't control. Each creature you control deals 1 damage to that creature.\nTo solve \u{2014} Three or more creatures attacked this turn. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} Creatures you control get +1/+0.";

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
    let damage_events: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        damage_events,
        vec![(damage_source, TargetRef::Object(first_target), 2)],
        "CR 120.1: the chosen creature, not the spell, must be the source of the 2 damage to the first target"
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

/// CR 120.1 + CR 603.3d + CR 608.2c: the printed Case's ETB trigger prompts its
/// controller for the chosen opponent-controlled creature, then each creature
/// that controller controls deals 1 damage to that creature in one batch.
#[test]
fn case_of_the_gateway_express_etb_trigger_prompts_and_deals_batch_to_chosen_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let source_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let other_opponent_creature = scenario
        .add_creature(P1, "Other Opponent Creature", 0, 9)
        .id();
    let chosen_creature = scenario
        .add_creature(P1, "Chosen Opponent Creature", 0, 9)
        .id();
    let case = {
        let mut builder = scenario.add_spell_to_hand(P0, "Case of the Gateway Express", false);
        builder
            .as_enchantment()
            .with_subtypes(vec!["Case"])
            .with_mana_cost(ManaCost::zero())
            .from_oracle_text(CASE_OF_THE_GATEWAY_EXPRESS_ORACLE);
        builder.id()
    };
    let mut runner = scenario.build();

    runner.cast(case).commit();

    let mut events = Vec::new();
    let mut saw_etb_target_prompt = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty() && saw_etb_target_prompt =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must be accepted");
                events.extend(result.events);
            }
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                ..
            } => {
                assert_eq!(
                    player, P0,
                    "the Case's controller must choose its ETB trigger target"
                );
                assert_eq!(
                    target_slots.len(),
                    1,
                    "the ETB trigger must prompt for exactly one target"
                );
                let legal = &target_slots[0].legal_targets;
                assert!(
                    legal.contains(&TargetRef::Object(chosen_creature))
                        && legal.contains(&TargetRef::Object(other_opponent_creature)),
                    "opponent-controlled creatures must be legal ETB targets; got {legal:?}"
                );
                assert!(
                    !legal.contains(&TargetRef::Object(source_a))
                        && !legal.contains(&TargetRef::Object(source_b)),
                    "the Case controller's own creatures must not be legal ETB targets; got {legal:?}"
                );
                let result = runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(chosen_creature)),
                    })
                    .expect("choosing the opponent-controlled creature must be legal");
                events.extend(result.events);
                saw_etb_target_prompt = true;
            }
            other => panic!("unexpected prompt while resolving the Case: {other:?}"),
        }
    }
    assert!(
        saw_etb_target_prompt,
        "the Case must surface its ETB target prompt"
    );
    assert_eq!(
        runner.state().objects[&case].zone,
        Zone::Battlefield,
        "the cast Case must enter the battlefield"
    );
    assert_eq!(
        runner.state().objects[&chosen_creature].damage_marked(Reader::Outside),
        2,
        "each of P0's two creatures must deal 1 damage to the chosen creature"
    );
    assert_eq!(
        runner.state().objects[&other_opponent_creature].damage_marked(Reader::Outside),
        0,
        "the unchosen opponent creature must not be damaged"
    );
    let damage_events: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        damage_events.len(),
        2,
        "one each-source batch must emit one damage event per source: {damage_events:?}"
    );
    for source in [source_a, source_b] {
        assert!(
            damage_events.iter().any(|(source_id, target, amount)| {
                *source_id == source
                    && *target == TargetRef::Object(chosen_creature)
                    && *amount == 1
            }),
            "source {source:?} must deal 1 to the chosen creature: {damage_events:?}"
        );
    }
    assert!(
        damage_events.iter().all(|(_, target, amount)| {
            *target == TargetRef::Object(chosen_creature) && *amount == 1
        }),
        "every damage event must hit the chosen creature for 1: {damage_events:?}"
    );
}
