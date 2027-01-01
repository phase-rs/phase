//! CR 303.4b + CR 611.3a: a restriction printed about the enchanted permanent, or
//! about a described group, binds to that subject and not to its own source.
//! Each of these cards used to stamp the restriction on itself, so the printed
//! subject attacked, blocked or activated freely.
//!
//! Every Oracle text below is verbatim MTGJSON text of the named card. The host
//! with both a {T} and a non-{T} ability is Skyshroud Elf; some tests make its
//! body an artifact creature or a flyer so that the restriction applies to it.
//! Arcanis the Omnipotent covers the non-mana activation path.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;

const STASIS_COCOON: &str = "Enchant artifact\nEnchanted artifact can't attack or block, and its activated abilities can't be activated.";
const SERRA_BESTIARY: &str = "Enchant creature\nAt the beginning of your upkeep, sacrifice this Aura unless you pay {W}{W}.\nEnchanted creature can't attack or block, and its activated abilities with {T} in their costs can't be activated.";
const KATABATIC_WINDS: &str = "Phasing (This phases in or out before you untap during each of your untap steps. While it's phased out, it's treated as though it doesn't exist.)\nCreatures with flying can't attack or block, and their activated abilities with {T} in their costs can't be activated.";
const DETAINMENT_SPELL: &str = "Enchant creature\nEnchanted creature's activated abilities can't be activated.\n{1}{W}: Attach this Aura to target creature.";
const STUPEFYING_TOUCH: &str = "Enchant creature\nWhen this Aura enters, draw a card.\nEnchanted creature's activated abilities can't be activated.";
const HOBBLE: &str = "Enchant creature\nWhen this Aura enters, draw a card.\nEnchanted creature can't attack.\nEnchanted creature can't block if it's black.";
const KIRTARS_DESIRE: &str = "Enchant creature\nEnchanted creature can't attack.\nThreshold \u{2014} Enchanted creature can't block as long as there are seven or more cards in your graveyard.";

const ARCANIS: &str = "{T}: Draw three cards.\n{2}{U}{U}: Return Arcanis to its owner's hand.";
const SKYSHROUD_ELF: &str = "{T}: Add {G}.\n{1}: Add {R} or {W}.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_card_to_library_top(P0, "Plains");
    // Pays Skyshroud Elf's {1}.
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario
}

fn aura(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    scenario
        .add_enchantment_to_hand_from_oracle(P0, name, "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn enchant(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) {
    runner.cast(aura).target_object(host).resolve();
    assert!(
        runner.state().objects[&host].attachments.contains(&aura),
        "the Aura must have attached"
    );
}

/// Whether `player`, holding priority, may activate ability `index` of `source`.
fn may_activate(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    let mut probe = GameRunner::from_state(runner.state().clone());
    probe
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: Default::default(),
        })
        .is_ok()
}

fn may_attack(runner: &GameRunner, attacker: ObjectId) -> bool {
    let mut probe = GameRunner::from_state(runner.state().clone());
    probe.advance_to_combat();
    probe
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .is_ok()
}

/// P0 attacks with `attacker`; reports whether P1 may block it with `blocker`.
fn may_block(runner: &GameRunner, attacker: ObjectId, blocker: ObjectId) -> bool {
    let mut probe = GameRunner::from_state(runner.state().clone());
    probe.advance_to_combat();
    probe
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attacker is unrestricted");
    for _ in 0..4 {
        match probe.state().waiting_for {
            WaitingFor::Priority { .. } => {
                probe.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => break,
        }
    }
    probe.declare_blockers(&[(blocker, attacker)]).is_ok()
}

fn pinger<'a>(
    scenario: &'a mut GameScenario,
    player: engine::types::player::PlayerId,
    name: &str,
) -> CardBuilder<'a> {
    scenario.add_creature_from_oracle(player, name, 1, 1, SKYSHROUD_ELF)
}

#[test]
fn stasis_cocoon_locks_the_enchanted_artifact_creature() {
    let mut scenario = scenario();
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let locked = pinger(&mut scenario, P0, "Locked")
        .as_artifact_creature()
        .id();
    let free = pinger(&mut scenario, P0, "Free")
        .as_artifact_creature()
        .id();
    let wall = scenario
        .add_creature(P1, "Golem", 3, 3)
        .as_artifact_creature()
        .id();
    let cocoon = aura(&mut scenario, "Stasis Cocoon", STASIS_COCOON);
    let second = aura(&mut scenario, "Stasis Cocoon", STASIS_COCOON);
    let mut runner = scenario.build();

    assert!(may_attack(&runner, locked));
    assert!(may_block(&runner, attacker, wall));

    enchant(&mut runner, cocoon, locked);
    enchant(&mut runner, second, wall);

    assert!(!may_attack(&runner, locked));
    assert!(may_attack(&runner, free));
    assert!(!may_block(&runner, attacker, wall));
    assert!(!may_activate(&runner, locked, 0));
    assert!(!may_activate(&runner, locked, 1));
    assert!(may_activate(&runner, free, 0));
}

#[test]
fn serra_bestiary_stops_only_abilities_with_a_tap_cost() {
    let mut scenario = scenario();
    let host = pinger(&mut scenario, P0, "Host").id();
    let bestiary = aura(&mut scenario, "Serra Bestiary", SERRA_BESTIARY);
    let mut runner = scenario.build();

    enchant(&mut runner, bestiary, host);

    assert!(!may_attack(&runner, host));
    assert!(
        !may_activate(&runner, host, 0),
        "{{T}} ability is prohibited"
    );
    assert!(may_activate(&runner, host, 1), "{{1}} ability is not");
}

/// The same split on abilities that are not mana abilities.
#[test]
fn serra_bestiary_splits_non_mana_abilities_by_tap_cost() {
    let mut scenario = scenario();
    let host = scenario
        .add_creature_from_oracle(P0, "Arcanis the Omnipotent", 3, 4, ARCANIS)
        .id();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let bestiary = aura(&mut scenario, "Serra Bestiary", SERRA_BESTIARY);
    let mut runner = scenario.build();

    assert!(may_activate(&runner, host, 0));

    enchant(&mut runner, bestiary, host);

    assert!(!may_activate(&runner, host, 0), "{{T}}: Draw is prohibited");
    assert!(may_activate(&runner, host, 1), "the return ability is not");
}

#[test]
fn katabatic_winds_grounds_flyers_only() {
    let mut scenario = scenario();
    let flyer = pinger(&mut scenario, P0, "Flyer").flying().id();
    let walker = pinger(&mut scenario, P0, "Walker").id();
    scenario.add_enchantment_from_oracle(P1, "Katabatic Winds", KATABATIC_WINDS);
    let runner = scenario.build();

    assert!(!may_attack(&runner, flyer));
    assert!(may_attack(&runner, walker));
    assert!(!may_activate(&runner, flyer, 0));
    assert!(may_activate(&runner, flyer, 1));
    assert!(may_activate(&runner, walker, 0));
}

#[test]
fn detainment_spell_and_stupefying_touch_silence_the_host() {
    for (name, oracle) in [
        ("Detainment Spell", DETAINMENT_SPELL),
        ("Stupefying Touch", STUPEFYING_TOUCH),
    ] {
        let mut scenario = scenario();
        let host = pinger(&mut scenario, P0, "Host").id();
        let other = pinger(&mut scenario, P0, "Other").id();
        let card = aura(&mut scenario, name, oracle);
        let mut runner = scenario.build();

        enchant(&mut runner, card, host);

        assert!(!may_activate(&runner, host, 0), "{name}");
        assert!(!may_activate(&runner, host, 1), "{name}");
        assert!(may_activate(&runner, other, 0), "{name}");
    }
}

#[test]
fn hobble_stops_only_a_black_host_from_blocking() {
    for (color, blocks) in [(ManaColor::Black, false), (ManaColor::Green, true)] {
        let mut scenario = scenario();
        let attacker = scenario.add_vanilla(P0, 2, 2);
        let host = scenario
            .add_creature(P1, "Host", 2, 2)
            .with_color(vec![color])
            .id();
        let hobble = aura(&mut scenario, "Hobble", HOBBLE);
        let mut runner = scenario.build();

        enchant(&mut runner, hobble, host);

        assert_eq!(may_block(&runner, attacker, host), blocks, "{color:?}");
    }
}

#[test]
fn kirtars_desire_stops_blocking_only_at_threshold() {
    for (graveyard, blocks) in [(6, true), (7, false)] {
        let mut scenario = scenario();
        let attacker = scenario.add_vanilla(P0, 2, 2);
        let host = scenario.add_creature(P1, "Host", 2, 2).id();
        scenario.with_graveyard(P0, &vec!["Plains"; graveyard]);
        let desire = aura(&mut scenario, "Kirtar's Desire", KIRTARS_DESIRE);
        let mut runner = scenario.build();

        enchant(&mut runner, desire, host);

        assert_eq!(
            may_block(&runner, attacker, host),
            blocks,
            "{graveyard} cards"
        );
    }
}
