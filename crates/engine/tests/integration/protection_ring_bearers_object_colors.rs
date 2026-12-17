//! CR 702.16a + CR 701.54b: "protection from Ring-bearers" (Lord of the
//! Nazgûl) reads the Ring-bearer designation from game state; CR 702.16i +
//! CR 608.2h: "protection from each of that creature's colors" (Éowyn,
//! Fearless Knight; Samite Elder) is one protection ability per color of the
//! referenced object, fixed when the effect is applied. CR 608.2c: a clause
//! that names its own population ("Legendary creatures you control gain …")
//! applies to that population, not to the parent's target.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::{ObjectId, PlayerId};

const LORD_NAME: &str = "Lord of the Nazgûl";
const LORD_ORACLE: &str = "Flying\nWraiths you control have protection from Ring-bearers.\nWhenever you cast an instant or sorcery spell, create a 3/3 black Wraith creature token with menace. Then if you control nine or more Wraiths, Wraiths you control have base power and toughness 9/9 until end of turn.";
const EOWYN_NAME: &str = "Éowyn, Fearless Knight";
const EOWYN_ORACLE: &str = "Haste\nWhen Éowyn enters, exile target creature an opponent controls with greater power. Legendary creatures you control gain protection from each of that creature's colors until end of turn.";
const SAMITE_ELDER_ORACLE: &str = "{T}: Choose target permanent you control. Creatures you control gain protection from each of that permanent's colors until end of turn.";
const WUMPUS_ORACLE: &str = "{B}: This creature deals 1 damage to each creature and each player.";
const PYROMANCER_ORACLE: &str = "{T}: This creature deals 1 damage to any target.";
const BIRTHDAY_ESCAPE_ORACLE: &str = "Draw a card. The Ring tempts you.";
const ACT_OF_TREASON_ORACLE: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
const DARKEST_HOUR_ORACLE: &str = "All creatures are black.";
const SYNCHRONIZED_CHARGE_ORACLE: &str = "Distribute two +1/+1 counters among one or two target creatures you control. Creatures you control with counters on them gain vigilance and trample until end of turn.\nHarmonize {4}{G} (You may cast this card from your graveyard for its harmonize cost. You may tap a creature you control to reduce that cost by {X}, where X is its power. Then exile this spell.)";
const GOBLIN_ARSONIST_ORACLE: &str =
    "When this creature dies, you may have it deal 1 damage to any target.";
const SHOCK_ORACLE: &str = "Shock deals 2 damage to any target.";
const ROYAL_ASSASSIN_ORACLE: &str = "{T}: Destroy target tapped creature.";
const DREADFUL_AS_THE_STORM_ORACLE: &str =
    "Target creature has base power and toughness 5/5 until end of turn. The Ring tempts you.";

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn protection_from(color: ManaColor) -> Keyword {
    Keyword::Protection(ProtectionTarget::Color(color))
}

fn keywords(runner: &GameRunner, id: ObjectId) -> Vec<Keyword> {
    runner.state().objects[&id].keywords.clone()
}

fn add_lord(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, LORD_NAME, 4, 3)
        .as_legendary()
        .with_subtypes(vec!["Wraith", "Noble"])
        .with_color(vec![ManaColor::Blue, ManaColor::Black])
        .from_oracle_text_with_keywords(&["Flying"], LORD_ORACLE)
        .id()
}

fn add_wraith(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Wraith", 3, 3)
        .with_subtypes(vec!["Wraith"])
        .with_color(vec![ManaColor::Black])
        .id()
}

/// CR 701.54a: cast Birthday Escape and choose `bearer` when the Ring tempts.
fn tempt_onto(runner: &mut GameRunner, escape: ObjectId, bearer: ObjectId) {
    runner.cast(escape).commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseRingBearer { candidates, .. } if candidates.contains(&bearer)
        ),
        "the Ring's temptation must offer {bearer:?}, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseRingBearer { target: bearer })
        .expect("choose the offered Ring-bearer");
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn add_birthday_escape(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Birthday Escape", false, BIRTHDAY_ESCAPE_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{U}"))
        .id()
}

fn advance_to_blockers(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
                    .expect("the Wraith attacks");
            }
            WaitingFor::DeclareBlockers { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward declare blockers");
            }
            other => panic!("unexpected prompt before blocks: {other:?}"),
        }
    }
    panic!("never reached the declare-blockers step");
}

#[test]
fn an_opponents_ring_bearer_cannot_block_a_wraith_but_another_creature_can() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_lord(&mut scenario, P0);
    let wraith = add_wraith(&mut scenario, P0);
    let bearer = scenario.add_creature(P1, "Ring-bearer", 2, 2).id();
    let other = scenario.add_creature(P1, "Bystander", 2, 2).id();
    let mut runner = scenario.build();
    // Fixture: P1's Ring-bearer designation (CR 701.54a), as a temptation sets it.
    runner.state_mut().ring_bearer.insert(P1, Some(bearer));

    advance_to_blockers(&mut runner, wraith);
    assert!(
        keywords(&runner, wraith).contains(&Keyword::Protection(ProtectionTarget::RingBearers)),
        "Lord of the Nazgûl grants its Wraiths protection from Ring-bearers"
    );

    // CR 702.16f: an attacking creature with protection can't be blocked by
    // creatures that have the stated quality.
    assert!(
        runner.declare_blockers(&[(bearer, wraith)]).is_err(),
        "P1's Ring-bearer must not be able to block the Wraith"
    );
    runner
        .declare_blockers(&[(other, wraith)])
        .expect("a creature that is not a Ring-bearer can block the Wraith");
}

#[test]
fn damage_from_your_own_ring_bearer_to_wraiths_is_prevented() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Blue, ManaType::Black, ManaType::Black]),
    );
    let lord = add_lord(&mut scenario, P0);
    let wraith = add_wraith(&mut scenario, P0);
    let wumpus = scenario
        .add_creature_from_oracle(P0, "Thrashing Wumpus", 3, 3, WUMPUS_ORACLE)
        .with_color(vec![ManaColor::Black])
        .id();
    let bystander = scenario.add_creature(P1, "Bystander", 3, 3).id();
    scenario.add_card_to_library_top(P0, "Island");
    let escape = add_birthday_escape(&mut scenario, P0);
    let mut runner = scenario.build();

    // Before the Ring tempts, the Wumpus is no Ring-bearer: its damage lands.
    runner.activate(wumpus, 0).resolve();
    assert_eq!(
        runner.state().objects[&wraith].damage_marked(Reader::Outside),
        1
    );
    assert_eq!(
        runner.state().objects[&bystander].damage_marked(Reader::Outside),
        1
    );

    // CR 701.54a: the Ring tempts P0, who chooses the Wumpus.
    tempt_onto(&mut runner, escape, wumpus);

    // CR 702.16e: damage from a source with the stated quality is prevented.
    // The quality is not player-relative, so P0's own Ring-bearer counts.
    runner.activate(wumpus, 0).resolve();
    assert_eq!(
        runner.state().objects[&wraith].damage_marked(Reader::Outside),
        1,
        "the Ring-bearer's damage to the Wraith is prevented"
    );
    assert_eq!(
        runner.state().objects[&lord].damage_marked(Reader::Outside),
        1,
        "Lord of the Nazgûl is itself a Wraith: only the first ping landed"
    );
    assert_eq!(
        runner.state().objects[&bystander].damage_marked(Reader::Outside),
        2,
        "a creature without protection still takes the damage"
    );
}

/// Whether `pinger`'s "{T}: deals 1 damage to any target" may target `wraith`
/// now. Probes the activation's target prompt and restores the state.
fn may_target(runner: &mut GameRunner, pinger: ObjectId, wraith: ObjectId) -> bool {
    let snapshot = runner.state().clone();
    runner
        .act(GameAction::ActivateAbility {
            source_id: pinger,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("activate Prodigal Pyromancer");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        target_slots[0]
            .legal_targets
            .contains(&TargetRef::Player(P1)),
        "reach guard: the prompt offers the usual targets"
    );
    let legal = target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(wraith));
    *runner.state_mut() = snapshot;
    legal
}

#[test]
fn a_ring_bearers_ability_cannot_target_a_wraith_while_it_bears_the_ring() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue, ManaType::Blue]));
    add_lord(&mut scenario, P0);
    let wraith = add_wraith(&mut scenario, P0);
    let pyromancer = scenario
        .add_creature_from_oracle(P0, "Prodigal Pyromancer", 1, 1, PYROMANCER_ORACLE)
        .with_color(vec![ManaColor::Red])
        .id();
    let successor = scenario.add_creature(P0, "Next Ring-bearer", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Island");
    scenario.add_card_to_library_top(P0, "Island");
    let first_escape = add_birthday_escape(&mut scenario, P0);
    let second_escape = add_birthday_escape(&mut scenario, P0);
    let mut runner = scenario.build();

    assert!(
        may_target(&mut runner, pyromancer, wraith),
        "before the Ring tempts, the Pyromancer may target the Wraith"
    );
    tempt_onto(&mut runner, first_escape, pyromancer);
    // CR 702.16b: no abilities from a source with the stated quality may
    // target a permanent with protection.
    assert!(
        !may_target(&mut runner, pyromancer, wraith),
        "a Ring-bearer's ability must not target a Wraith"
    );
    // CR 701.54a: the designation lasts only until another creature becomes
    // that player's Ring-bearer.
    tempt_onto(&mut runner, second_escape, successor);
    assert!(
        may_target(&mut runner, pyromancer, wraith),
        "the former Ring-bearer may target the Wraith again"
    );
}

#[test]
fn a_stolen_ring_bearer_is_no_longer_a_ring_bearer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Colorless, ManaType::Colorless, ManaType::Red]),
    );
    add_lord(&mut scenario, P0);
    let wraith = add_wraith(&mut scenario, P0);
    let pyromancer = scenario
        .add_creature_from_oracle(P1, "Prodigal Pyromancer", 1, 1, PYROMANCER_ORACLE)
        .with_color(vec![ManaColor::Red])
        .id();
    let treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}"))
        .id();
    let mut runner = scenario.build();
    // Fixture: P1's Ring-bearer designation (CR 701.54a), as a temptation sets it.
    runner.state_mut().ring_bearer.insert(P1, Some(pyromancer));

    runner.cast(treason).target_objects(&[pyromancer]).resolve();

    assert_eq!(
        runner.state().objects[&pyromancer].controller,
        P0,
        "reach guard: Act of Treason took control"
    );
    // CR 701.54a: a Ring-bearer stops being one when another player gains
    // control of it, so its ability (now P0's, with haste) may target the Wraith.
    assert!(
        may_target(&mut runner, pyromancer, wraith),
        "the stolen creature is no Ring-bearer for anyone"
    );
}

fn cast_eowyn(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Red,
            ManaType::White,
        ]),
    );
    scenario
        .add_creature_to_hand(P0, EOWYN_NAME, 3, 4)
        .as_legendary()
        .with_subtypes(vec!["Human", "Knight"])
        .with_color(vec![ManaColor::Red, ManaColor::White])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}{W}"))
        .from_oracle_text_with_keywords(&["Haste"], EOWYN_ORACLE)
        .id()
}

/// Cast Éowyn, target `victim` with her enters trigger, and resolve it,
/// returning the events of the resolution.
fn resolve_eowyn(runner: &mut GameRunner, eowyn: ObjectId, victim: ObjectId) -> Vec<GameEvent> {
    runner.cast(eowyn).commit();
    let mut events = Vec::new();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { target_slots, .. } => {
                assert!(target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(victim)));
                let result = runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(victim)],
                    })
                    .expect("target the creature with greater power");
                events.extend(result.events);
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => events.extend(
                runner
                    .pass_holding_team()
                    .expect("pass priority to resolve the stack"),
            ),
            other => panic!("unexpected prompt while resolving Éowyn: {other:?}"),
        }
    }
    panic!("Éowyn's trigger never finished resolving");
}

#[test]
fn eowyn_gives_your_legendary_creatures_protection_from_each_color_of_the_exiled_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let eowyn = cast_eowyn(&mut scenario);
    let legend = scenario
        .add_creature(P0, "Legendary ally", 2, 2)
        .as_legendary()
        .id();
    let commoner = scenario.add_creature(P0, "Nonlegendary ally", 2, 2).id();
    let latecomer = scenario
        .add_creature_to_hand(P0, "Late legend", 1, 1)
        .as_legendary()
        .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
        .id();
    let victim = scenario
        .add_creature(P1, "Red-green brute", 5, 5)
        .with_color(vec![ManaColor::Red, ManaColor::Green])
        .id();
    let mut runner = scenario.build();

    resolve_eowyn(&mut runner, eowyn, victim);

    assert_eq!(
        runner.state().objects[&victim].zone,
        engine::types::Zone::Exile
    );
    // CR 702.16i: one protection ability per color of that creature; CR 608.2c:
    // they go to the legendary creatures you control, Éowyn included.
    for id in [eowyn, legend] {
        let kws = keywords(&runner, id);
        assert!(
            kws.contains(&protection_from(ManaColor::Red)),
            "{id:?}: {kws:?}"
        );
        assert!(
            kws.contains(&protection_from(ManaColor::Green)),
            "{id:?}: {kws:?}"
        );
        assert!(!kws.contains(&protection_from(ManaColor::White)));
    }
    let commoner_kws = keywords(&runner, commoner);
    assert!(
        !commoner_kws.contains(&protection_from(ManaColor::Red))
            && !commoner_kws.contains(&protection_from(ManaColor::Green)),
        "a nonlegendary creature gains nothing: {commoner_kws:?}"
    );

    // CR 611.2c: the affected set is fixed when the effect begins, so a
    // legendary creature cast afterwards gets nothing.
    runner.cast(latecomer).resolve();
    assert_eq!(
        runner.state().objects[&latecomer].zone,
        engine::types::Zone::Battlefield,
        "reach guard: the late legend resolved"
    );
    assert!(
        !keywords(&runner, latecomer).contains(&protection_from(ManaColor::Red)),
        "a legendary creature that arrives later gets nothing"
    );

    // CR 514.2: "until end of turn" ends at cleanup.
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("declare no attackers");
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert!(keywords(&runner, eowyn).contains(&protection_from(ManaColor::Red)));
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert!(!keywords(&runner, eowyn).contains(&protection_from(ManaColor::Red)));
}

#[test]
fn eowyn_reads_the_exiled_creatures_colors_as_it_last_existed_on_the_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let eowyn = cast_eowyn(&mut scenario);
    let victim = scenario
        .add_creature(P1, "Green brute", 5, 5)
        .with_color(vec![ManaColor::Green])
        .id();
    // Darkest Hour makes every creature black on the battlefield only.
    scenario.add_enchantment_from_oracle(P1, "Darkest Hour", DARKEST_HOUR_ORACLE);
    let mut runner = scenario.build();

    resolve_eowyn(&mut runner, eowyn, victim);

    // Éowyn's ruling: the creature's colors just before it left the battlefield.
    let kws = keywords(&runner, eowyn);
    assert!(kws.contains(&protection_from(ManaColor::Black)), "{kws:?}");
    assert!(!kws.contains(&protection_from(ManaColor::Green)), "{kws:?}");
}

#[test]
fn eowyn_exiling_a_colorless_creature_grants_no_protection() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let eowyn = cast_eowyn(&mut scenario);
    let victim = scenario.add_creature(P1, "Colorless construct", 5, 5).id();
    let mut runner = scenario.build();
    let effects_before = runner.state().transient_continuous_effects.len();

    let events = resolve_eowyn(&mut runner, eowyn, victim);

    assert_eq!(
        runner.state().objects[&victim].zone,
        engine::types::Zone::Exile,
        "reach guard: the exile happened"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::GenericEffect,
                ..
            }
        )),
        "reach guard: the protection grant itself resolved"
    );
    assert!(!keywords(&runner, eowyn)
        .iter()
        .any(|kw| matches!(kw, Keyword::Protection(_))));
    // CR 609.3: an effect that would do nothing installs nothing.
    assert_eq!(
        runner.state().transient_continuous_effects.len(),
        effects_before
    );
}

#[test]
fn samite_elder_grants_your_creatures_protection_from_each_color_of_the_chosen_permanent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elder = scenario
        .add_creature_from_oracle(P0, "Samite Elder", 1, 2, SAMITE_ELDER_ORACLE)
        .with_color(vec![ManaColor::White])
        .id();
    let chosen = scenario
        .add_creature(P0, "Red-green ally", 2, 2)
        .with_color(vec![ManaColor::Red, ManaColor::Green])
        .id();
    let opposing = scenario.add_creature(P1, "Opposing creature", 2, 2).id();
    scenario.with_mana_pool(P0, mana(&[ManaType::Black]));
    let darkest_hour = scenario
        .add_spell_to_hand(P0, "Darkest Hour", false)
        .as_enchantment()
        .with_mana_cost(parse_mtgjson_mana_cost("{B}"))
        .from_oracle_text(DARKEST_HOUR_ORACLE)
        .id();
    let mut runner = scenario.build();

    runner
        .activate(elder, 0)
        .target_objects(&[chosen])
        .resolve();

    // CR 702.16i + CR 608.2c: every creature you control, not just the chosen one.
    for id in [elder, chosen] {
        let kws = keywords(&runner, id);
        assert!(
            kws.contains(&protection_from(ManaColor::Red)),
            "{id:?}: {kws:?}"
        );
        assert!(
            kws.contains(&protection_from(ManaColor::Green)),
            "{id:?}: {kws:?}"
        );
    }
    assert!(!keywords(&runner, opposing).contains(&protection_from(ManaColor::Red)));

    // Samite Elder's ruling: recoloring the permanent later changes nothing.
    runner.cast(darkest_hour).resolve();
    assert_eq!(
        runner.state().objects[&chosen].color,
        vec![ManaColor::Black],
        "reach guard: Darkest Hour recolored the chosen permanent"
    );
    let kws = keywords(&runner, elder);
    assert!(kws.contains(&protection_from(ManaColor::Red)), "{kws:?}");
    assert!(kws.contains(&protection_from(ManaColor::Green)), "{kws:?}");
    assert!(!kws.contains(&protection_from(ManaColor::Black)), "{kws:?}");
}

#[test]
fn synchronized_charge_grants_every_creature_you_control_with_counters_not_only_its_targets() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless, ManaType::Green]));
    let target = scenario.add_creature(P0, "Targeted creature", 2, 2).id();
    let countered = scenario
        .add_creature(P0, "Creature with a counter", 2, 2)
        .with_plus_counters(1)
        .id();
    let plain = scenario
        .add_creature(P0, "Creature without counters", 2, 2)
        .id();
    let charge = scenario
        .add_spell_to_hand(P0, "Synchronized Charge", false)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .from_oracle_text_with_keywords(&["Harmonize"], SYNCHRONIZED_CHARGE_ORACLE)
        .id();
    let mut runner = scenario.build();

    runner.cast(charge).target_objects(&[target]).resolve();

    assert_eq!(
        runner.state().objects[&target]
            .counters(Reader::Outside)
            .values()
            .sum::<u32>(),
        2,
        "reach guard: both counters went on the one target"
    );
    for id in [target, countered] {
        let kws = keywords(&runner, id);
        assert!(kws.contains(&Keyword::Vigilance), "{id:?}: {kws:?}");
        assert!(kws.contains(&Keyword::Trample), "{id:?}: {kws:?}");
    }
    assert!(!keywords(&runner, plain).contains(&Keyword::Trample));
}

#[test]
fn a_dead_ring_bearers_trigger_cannot_target_a_wraith() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Red]));
    let lord = add_lord(&mut scenario, P0);
    let arsonist = scenario
        .add_creature_from_oracle(P1, "Goblin Arsonist", 1, 1, GOBLIN_ARSONIST_ORACLE)
        .with_color(vec![ManaColor::Red])
        .id();
    let bystander = scenario.add_creature(P0, "Bystander", 2, 2).id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();
    let mut runner = scenario.build();
    // Fixture: P1's Ring-bearer designation (CR 701.54a), as a temptation sets it.
    runner.state_mut().ring_bearer.insert(P1, Some(arsonist));

    runner.cast(shock).target_objects(&[arsonist]).commit();
    let mut offered = None;
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                ..
            } => {
                assert_eq!(player, P1, "the Arsonist's controller chooses");
                offered = Some(target_slots[0].legal_targets.clone());
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(bystander)],
                    })
                    .expect("the Arsonist's trigger may target another creature");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the Arsonist's damage");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("pass priority to resolve the stack");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    let offered = offered.expect("reach guard: the Arsonist's dies trigger asked for a target");
    assert_eq!(
        runner.state().objects[&arsonist].zone,
        engine::types::Zone::Graveyard,
        "reach guard: Shock killed the Ring-bearer"
    );
    // CR 702.16b + CR 113.7a: the departed source is read as it last existed,
    // when it was a Ring-bearer.
    assert!(
        !offered.contains(&TargetRef::Object(lord)),
        "the dead Ring-bearer's trigger must not target Lord of the Nazgûl: {offered:?}"
    );
    assert!(offered.contains(&TargetRef::Object(bystander)));
    assert_eq!(
        runner.state().objects[&bystander].damage_marked(Reader::Outside),
        1
    );
}

/// Pass priority once for whoever holds it.
fn pass(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).expect("pass priority");
}

#[test]
fn a_ring_bearer_that_leaves_before_its_activation_resolves_cannot_destroy_a_wraith() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lord = add_lord(&mut scenario, P0);
    let assassin = scenario
        .add_creature_from_oracle(P1, "Royal Assassin", 1, 1, ROYAL_ASSASSIN_ORACLE)
        .with_color(vec![ManaColor::Black])
        .id();
    let dreadful = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Dreadful as the Storm",
            true,
            DREADFUL_AS_THE_STORM_ORACLE,
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P1, "Shock", true, SHOCK_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();
    scenario.add_card_to_library_top(P1, "Island");
    let mut runner = scenario.build();

    // P0 attacks with Lord of the Nazgûl, which stays tapped (it has no vigilance).
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(lord, AttackTarget::Player(P1))])
        .expect("Lord of the Nazgûl attacks");
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .declare_blockers(&[])
                    .expect("P1 declares no blockers");
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::PostCombatMain => break,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass through combat");
            }
            other => panic!("unexpected prompt during combat: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert!(
        runner.state().objects[&lord].tapped,
        "reach guard: Lord attacked"
    );
    // Fixture: P1's mana for the two responses (mana empties between steps,
    // CR 106.4, so it is added in the postcombat main phase).
    for unit in mana(&[
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Blue,
        ManaType::Red,
    ]) {
        runner.state_mut().players[1].mana_pool.add(unit);
    }

    // P0 passes; P1 activates Royal Assassin at Lord while the Assassin is no
    // Ring-bearer, so the target is legal (CR 601.2c).
    pass(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: assassin,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P1 activates Royal Assassin");
    // Lord is the only tapped creature, so the engine may announce it as the
    // sole legal target without a prompt.
    if let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone() {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(lord)));
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(lord)],
            })
            .expect("target the tapped Lord");
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the activation is on the stack"
    );
    let activation = runner.state().stack[0].ability().expect("the activation");
    assert_eq!(activation.source_id, assassin);
    assert_eq!(activation.targets, vec![TargetRef::Object(lord)]);

    // In response, Dreadful as the Storm makes the tapped Assassin P1's Ring-bearer.
    runner.cast(dreadful).target_objects(&[lord]).commit();
    pass(&mut runner);
    pass(&mut runner);
    // The Assassin is P1's only creature, so the temptation may choose it
    // without a prompt (CR 701.54a).
    if let WaitingFor::ChooseRingBearer { player, candidates } = runner.state().waiting_for.clone()
    {
        assert_eq!(player, P1);
        assert!(candidates.contains(&assassin));
        runner
            .act(GameAction::ChooseRingBearer { target: assassin })
            .expect("choose the Assassin as Ring-bearer");
    }
    assert_eq!(
        runner.state().ring_bearer.get(&P1).copied().flatten(),
        Some(assassin),
        "reach guard: the Assassin is P1's Ring-bearer"
    );

    // Then Shock kills the Assassin while its activation waits on the stack.
    pass(&mut runner);
    runner.cast(shock).target_objects(&[assassin]).commit();
    pass(&mut runner);
    pass(&mut runner);
    assert_eq!(
        runner.state().objects[&assassin].zone,
        engine::types::Zone::Graveyard,
        "reach guard: Shock killed the Ring-bearer"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the activation is still waiting"
    );

    // CR 608.2b + CR 702.16b: on resolution the departed source is read as it
    // last existed, a Ring-bearer, so Lord is an illegal target.
    pass(&mut runner);
    pass(&mut runner);
    assert_eq!(
        runner.state().objects[&lord].zone,
        engine::types::Zone::Battlefield,
        "Lord of the Nazgûl survives the departed Ring-bearer's activation"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
