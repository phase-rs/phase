//! Damage effects limited to a class of sources: "colorless sources",
//! "non-Human sources" and "any source you control".
//!
//! Prodigal Pyromancer is a red Human Wizard; Rod of Ruin is a colorless
//! artifact with no creature type. Each deals 1 damage from its own ability.
//! Mogg Fanatic, a red Goblin, is gone before its damage is dealt, so the class
//! is read from its last known information (CR 609.7b, CR 608.2h).

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const ROD_OF_RUIN: &str = "{3}, {T}: This artifact deals 1 damage to any target.";
const MOGG_FANATIC: &str = "Sacrifice this creature: It deals 1 damage to any target.";
const MOONLACE: &str = "Target spell or permanent becomes colorless.";
const GHOST_LIT_RAIDER: &str = "{2}{R}, {T}: This creature deals 2 damage to target creature.\nChannel \u{2014} {3}{R}, Discard this card: It deals 4 damage to target creature.";
const SHALLOW_GRAVE: &str = "Return the top creature card of your graveyard to the battlefield. That creature gains haste until end of turn. Exile it at the beginning of the next end step.";
const LITHOMANCERS_FOCUS: &str = "Target creature gets +2/+2 until end of turn. Prevent all damage that would be dealt to that creature this turn by colorless sources.";
const HEAVY_FOG: &str = "Cast this spell only during the declare attackers step and only if you've been attacked this step.\nPrevent all damage that would be dealt to you this turn by attacking creatures.";
const WALL_OF_VAPOR: &str = "Defender (This creature can't attack.)\nPrevent all damage that would be dealt to this creature by creatures it's blocking.";
const LABYRINTH_OF_SKOPHOS: &str =
    "{T}: Add {C}.\n{4}, {T}: Remove target attacking or blocking creature from combat.";
const NERIV: &str = "Flying\nIf a creature you control that entered this turn would deal damage, it deals twice that much damage instead.";
const UNCIVIL_UNREST: &str = "Nontoken creatures you control have riot. (They enter with your choice of a +1/+1 counter or haste.)\nIf a creature you control with a +1/+1 counter on it would deal damage to a permanent or player, it deals double that damage instead.";
const REPEL_THE_ABOMINABLE: &str =
    "Prevent all damage that would be dealt this turn by non-Human sources.";
const QUEST_FOR_PURE_FLAME: &str = "Whenever a source you control deals damage to an opponent, you may put a quest counter on this enchantment.\nRemove four quest counters from this enchantment and sacrifice it: If any source you control would deal damage to a permanent or player this turn, it deals double that damage to that permanent or player instead.";

const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const ENERGY_FIELD: &str = "Prevent all damage that would be dealt to you by sources you don't control.\nWhen a card is put into your graveyard from anywhere, sacrifice this enchantment.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn pyromancer(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(controller, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
        .with_subtypes(vec!["Human", "Wizard"])
        .with_color(vec![ManaColor::Red])
        .id()
}

/// Rod of Ruin under P0's control with the mana to use it.
fn rod(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 3],
    );
    scenario
        .add_artifact_from_oracle(P0, "Rod of Ruin", ROD_OF_RUIN)
        .id()
}

fn life_lost_to(runner: &mut GameRunner, source: ObjectId) -> i32 {
    let before = runner.life(P1);
    runner.activate(source, 0).target_player(P1).resolve();
    before - runner.life(P1)
}

/// Puts an ability of `source` on the stack aimed at `target`, and leaves it there.
fn activate_onto_stack(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    target: ObjectId,
) {
    let mut action = GameAction::ActivateAbility {
        source_id: source,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    };
    loop {
        runner.act(action).expect("activation step accepted");
        action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
    }
    assert_eq!(runner.state().stack.len(), 1);
}

#[test]
fn lithomancers_focus_prevents_damage_from_colorless_sources_only() {
    let mut scenario = scenario();
    let pyromancer = pyromancer(&mut scenario, P0);
    let rod = rod(&mut scenario);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let focus = scenario
        .add_spell_to_hand_from_oracle(P0, "Lithomancer's Focus", true, LITHOMANCERS_FOCUS)
        .id();
    let mut runner = scenario.build();
    runner.cast(focus).target_object(giant).resolve();
    assert_eq!(
        runner.state().objects[&giant].power(Reader::Outside),
        Some(5)
    );

    runner.activate(rod, 0).target_object(giant).resolve();
    assert_eq!(
        runner.state().objects[&giant].damage_marked(Reader::Outside),
        0
    );
    runner
        .activate(pyromancer, 0)
        .target_object(giant)
        .resolve();
    assert_eq!(
        runner.state().objects[&giant].damage_marked(Reader::Outside),
        1
    );
}

#[test]
fn repel_the_abominable_lets_human_sources_deal_damage() {
    let mut scenario = scenario();
    let pyromancer = pyromancer(&mut scenario, P0);
    let rod = rod(&mut scenario);
    let repel = scenario
        .add_spell_to_hand_from_oracle(P0, "Repel the Abominable", true, REPEL_THE_ABOMINABLE)
        .id();
    let mut runner = scenario.build();
    runner.cast(repel).resolve();

    assert_eq!(life_lost_to(&mut runner, rod), 0);
    assert_eq!(life_lost_to(&mut runner, pyromancer), 1);
}

fn mogg_fanatic(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Mogg Fanatic", 1, 1, MOGG_FANATIC)
        .with_subtypes(vec!["Goblin"])
        .with_color(vec![ManaColor::Red])
        .id()
}

#[test]
fn repel_the_abominable_reads_a_sacrificed_source_as_it_last_existed() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for human in [false, true] {
        let mut scenario = scenario();
        let fanatic = mogg_fanatic(&mut scenario);
        let changeling = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db);
        let repel = scenario
            .add_spell_to_hand_from_oracle(P0, "Repel the Abominable", true, REPEL_THE_ABOMINABLE)
            .id();
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types = vec!["Goblin".to_string(), "Human".to_string()];
        runner.cast(repel).resolve();
        if human {
            runner
                .activate(changeling, 0)
                .target_object(fanatic)
                .resolve();
        }
        assert_eq!(
            runner.state().objects[&fanatic]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Human"),
            human
        );

        assert_eq!(life_lost_to(&mut runner, fanatic), i32::from(human));
        assert!(!runner.state().battlefield.contains(&fanatic));
    }
}

#[test]
fn lithomancers_focus_reads_a_sacrificed_source_as_it_last_existed() {
    for colorless in [false, true] {
        let mut scenario = scenario();
        let fanatic = mogg_fanatic(&mut scenario);
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let focus = scenario
            .add_spell_to_hand_from_oracle(P0, "Lithomancer's Focus", true, LITHOMANCERS_FOCUS)
            .id();
        let moonlace = scenario
            .add_spell_to_hand_from_oracle(P0, "Moonlace", true, MOONLACE)
            .id();
        let mut runner = scenario.build();
        runner.cast(focus).target_object(giant).resolve();
        if colorless {
            runner.cast(moonlace).target_object(fanatic).resolve();
        }

        runner.activate(fanatic, 0).target_object(giant).resolve();
        assert!(!runner.state().battlefield.contains(&fanatic));
        assert_eq!(
            runner.state().objects[&giant].damage_marked(Reader::Outside),
            u32::from(!colorless)
        );
    }
}

/// The source of a channel ability is the card in the graveyard (CR 400.7j). If Shallow
/// Grave returns that card, the permanent is a new object, and its color is not the source's.
#[test]
fn lithomancers_focus_reads_the_color_of_a_channeled_card() {
    for returned in [false, true] {
        let mut scenario = scenario();
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        let raider = scenario
            .add_creature_to_hand_from_oracle(P0, "Ghost-Lit Raider", 2, 1, GHOST_LIT_RAIDER)
            .with_subtypes(vec!["Spirit"])
            .with_color(vec![ManaColor::Red])
            .id();
        let [focus, grave, moonlace] = [
            ("Lithomancer's Focus", LITHOMANCERS_FOCUS),
            ("Shallow Grave", SHALLOW_GRAVE),
            ("Moonlace", MOONLACE),
        ]
        .map(|(name, text)| {
            scenario
                .add_spell_to_hand_from_oracle(P0, name, true, text)
                .id()
        });
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 4],
        );
        let mut runner = scenario.build();
        runner.cast(focus).target_object(giant).resolve();
        activate_onto_stack(&mut runner, raider, 1, giant);
        assert_eq!(runner.state().objects[&raider].zone, Zone::Graveyard);
        if returned {
            drop(runner.cast(grave).commit());
            runner.resolve_top();
            assert_eq!(runner.state().stack.len(), 1);
            drop(runner.cast(moonlace).target_object(raider).commit());
            runner.resolve_top();
            assert_eq!(runner.state().objects[&raider].zone, Zone::Battlefield);
            assert!(runner.state().objects[&raider].color.is_empty());
        }

        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&giant].damage_marked(Reader::Outside),
            4
        );
    }
}

#[test]
fn neriv_doubles_damage_from_a_sacrificed_creature_that_entered_this_turn() {
    for cast_this_turn in [false, true] {
        let mut scenario = scenario();
        scenario.add_creature_from_oracle(P0, "Neriv, Heart of the Storm", 4, 5, NERIV);
        let fanatic = if cast_this_turn {
            scenario
                .add_creature_to_hand_from_oracle(P0, "Mogg Fanatic", 1, 1, MOGG_FANATIC)
                .id()
        } else {
            mogg_fanatic(&mut scenario)
        };
        let mut runner = scenario.build();
        if cast_this_turn {
            runner.cast(fanatic).resolve();
        }

        assert_eq!(
            life_lost_to(&mut runner, fanatic),
            1 + i32::from(cast_this_turn)
        );
        assert!(!runner.state().battlefield.contains(&fanatic));
    }
}

#[test]
fn uncivil_unrest_reads_the_counters_a_sacrificed_source_had() {
    for counters in [0, 1] {
        let mut scenario = scenario();
        scenario.add_enchantment_from_oracle(P0, "Uncivil Unrest", UNCIVIL_UNREST);
        let fanatic = mogg_fanatic(&mut scenario);
        if counters > 0 {
            scenario.with_counter(fanatic, CounterType::Plus1Plus1, counters);
        }
        let mut runner = scenario.build();

        assert_eq!(
            life_lost_to(&mut runner, fanatic),
            1 + i32::from(counters > 0)
        );
        assert!(!runner.state().battlefield.contains(&fanatic));
    }
}

/// Heavy Fog ruling (2009-10-01): damage is prevented if its source was attacking
/// when it left the battlefield.
#[test]
fn heavy_fog_prevents_damage_from_a_creature_sacrificed_while_attacking() {
    for attacking in [false, true] {
        let mut scenario = scenario();
        let fanatic = mogg_fanatic(&mut scenario);
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let fog = scenario
            .add_spell_to_hand_from_oracle(P1, "Heavy Fog", true, HEAVY_FOG)
            .id();
        let mut runner = scenario.build();
        runner.pass_both_players();
        let attacker = if attacking { fanatic } else { giant };
        runner
            .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .expect("the creature attacks");
        runner
            .act(GameAction::PassPriority)
            .expect("P1 gets priority");
        runner.cast(fog).resolve();
        assert_eq!(runner.state().phase, Phase::DeclareAttackers);

        assert_eq!(life_lost_to(&mut runner, fanatic), i32::from(!attacking));
        assert!(!runner.state().battlefield.contains(&fanatic));
    }
}

/// The Wall must still be blocking (CR 506.4) when the damage would be dealt, and the
/// departed Fanatic must be what it was blocking.
#[test]
fn wall_of_vapor_prevents_damage_from_a_sacrificed_creature_it_is_blocking() {
    for (blocks_fanatic, removed) in [(false, false), (true, false), (true, true)] {
        let mut scenario = scenario();
        let fanatic = mogg_fanatic(&mut scenario);
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let wall = scenario
            .add_creature_from_oracle(P1, "Wall of Vapor", 0, 1, WALL_OF_VAPOR)
            .id();
        let labyrinth = scenario
            .add_land_from_oracle(P1, "Labyrinth of Skophos", LABYRINTH_OF_SKOPHOS)
            .id();
        let mut runner = scenario.build();
        runner.pass_both_players();
        runner
            .declare_attackers(&[
                (fanatic, AttackTarget::Player(P1)),
                (giant, AttackTarget::Player(P1)),
            ])
            .expect("both creatures attack");
        runner.pass_both_players();
        let attacker = if blocks_fanatic { fanatic } else { giant };
        runner
            .declare_blockers(&[(wall, attacker)])
            .expect("the Wall blocks");

        activate_onto_stack(&mut runner, fanatic, 0, wall);
        if removed {
            for _ in 0..4 {
                let mana = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
                let _ = runner.state_mut().add_mana_to_pool(P1, mana);
            }
            runner
                .act(GameAction::PassPriority)
                .expect("P1 gets priority");
            runner.activate(labyrinth, 1).target_object(wall).resolve();
        }
        runner.advance_until_stack_empty();

        assert!(!runner.state().battlefield.contains(&fanatic));
        assert_eq!(runner.state().phase, Phase::DeclareBlockers);
        assert_eq!(
            runner.state().battlefield.contains(&wall),
            blocks_fanatic && !removed
        );
    }
}

/// P0 casts P1's Hypothesizzle from the graveyard with Memory Plunder, or P1 casts it from
/// hand. Its caster discards a Sol Ring and aims the 4 damage at `target`; returns the damage
/// marked there and the life the caster gained.
fn hypothesizzle_damage(
    mut scenario: GameScenario,
    stolen: bool,
    target: ObjectId,
    before: impl FnOnce(&mut GameRunner),
) -> (u32, i32) {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let (caster, zone) = if stolen {
        (P0, Zone::Graveyard)
    } else {
        (P1, Zone::Hand)
    };
    let hypothesizzle = scenario.add_real_card(P1, "Hypothesizzle", zone, db);
    let plunder = scenario.add_real_card(P0, "Memory Plunder", Zone::Hand, db);
    scenario.add_real_card(caster, "Sol Ring", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(caster, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    before(&mut runner);
    for mana in [ManaType::Blue, ManaType::Red] {
        for _ in 0..4 {
            let unit = ManaUnit::new(mana, ObjectId(0), false, vec![]);
            let _ = runner.state_mut().add_mana_to_pool(caster, unit);
        }
    }
    if stolen {
        drop(runner.cast(plunder).target_object(hypothesizzle).commit());
    } else {
        runner
            .act(GameAction::PassPriority)
            .expect("P1 gets priority");
        drop(runner.cast(hypothesizzle).commit());
    }

    let life = runner.life(caster);
    let mut targeted = 0;
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(*player, caster);
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::TriggerTargetSelection { player, .. } => {
                assert_eq!(*player, caster);
                assert_eq!(runner.state().objects[&hypothesizzle].zone, Zone::Graveyard);
                targeted += 1;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("step accepted");
    }
    assert_eq!(targeted, 1);
    (
        runner.state().objects[&target].damage_marked(Reader::Outside),
        runner.life(caster) - life,
    )
}

/// CR 603.7d + CR 702.15c: Hypothesizzle had lifelink as it last existed on the stack, so its
/// "when you do" damage still gains life.
#[test]
fn reflexive_damage_keeps_the_lifelink_granted_to_its_spell() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for granted in [false, true] {
        let mut scenario = scenario();
        let ancients = scenario
            .add_creature(P0, "Indomitable Ancients", 2, 10)
            .id();
        if granted {
            scenario.add_real_card(P1, "Firesong and Sunspeaker", Zone::Battlefield, db);
        }
        let gained = if granted { 4 } else { 0 };
        assert_eq!(
            hypothesizzle_damage(scenario, false, ancients, |_| {}),
            (4, gained)
        );
    }
}

/// CR 603.7d + CR 603.12: the source of "when you do" is the spell, which P0 controlled when
/// it left the stack, although the card is in P1's graveyard.
#[test]
fn quest_for_pure_flame_reads_the_controller_of_a_reflexive_abilitys_spell() {
    for (stolen, damage) in [(true, 8), (false, 4)] {
        let mut scenario = scenario();
        let ancients = scenario
            .add_creature(P1, "Indomitable Ancients", 2, 10)
            .id();
        let quest = scenario
            .add_enchantment_from_oracle(P0, "Quest for Pure Flame", QUEST_FOR_PURE_FLAME)
            .id();
        scenario.with_counter(quest, CounterType::Generic("quest".to_string()), 4);
        let (marked, _) = hypothesizzle_damage(scenario, stolen, ancients, |runner| {
            runner.activate(quest, 0).resolve();
        });
        assert_eq!(marked, damage);
    }
}

/// The Channel ability of a card in hand.
fn channel_ability(runner: &GameRunner, card: ObjectId) -> usize {
    runner.state().objects[&card]
        .abilities
        .iter()
        .position(|ability| ability.activation_zone == Some(Zone::Hand))
        .expect("the card has a Channel ability")
}

/// Passes priority until `player` holds it; in a team game the whole team passes.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    panic!("{player:?} never received priority");
}

/// `thief` takes `creature` with Ray of Command and returns it to its owner's hand with
/// Unsummon, so the permanent it last was had another controller than the card has now.
fn steal_and_return(
    runner: &mut GameRunner,
    thief: PlayerId,
    creature: ObjectId,
    [ray, unsummon]: [ObjectId; 2],
) {
    pass_priority_to(runner, thief);
    runner.cast(ray).target_object(creature).resolve();
    assert_eq!(runner.state().objects[&creature].controller, thief);
    pass_priority_to(runner, thief);
    runner.cast(unsummon).target_object(creature).resolve();
    assert_eq!(runner.state().objects[&creature].zone, Zone::Hand);
}

fn thief_spells(scenario: &mut GameScenario, thief: PlayerId) -> [ObjectId; 2] {
    [("Ray of Command", RAY_OF_COMMAND), ("Unsummon", UNSUMMON)].map(|(name, text)| {
        scenario
            .add_spell_to_hand_from_oracle(thief, name, true, text)
            .id()
    })
}

/// CR 108.4a: the source of the damage is the card in P0's graveyard, which is P0's although
/// P1 controlled the permanent it last was.
#[test]
fn quest_for_pure_flame_counts_channel_damage_from_a_card_an_opponent_once_controlled() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for stolen in [false, true] {
        let mut scenario = scenario();
        let quest = scenario
            .add_enchantment_from_oracle(P0, "Quest for Pure Flame", QUEST_FOR_PURE_FLAME)
            .id();
        let zone = if stolen {
            Zone::Battlefield
        } else {
            Zone::Hand
        };
        let sniper = scenario.add_real_card(P0, "Twinshot Sniper", zone, db);
        let spells = thief_spells(&mut scenario, P1);
        let mut runner = scenario.build();
        if stolen {
            steal_and_return(&mut runner, P1, sniper, spells);
        }

        pass_priority_to(&mut runner, P0);
        for _ in 0..2 {
            let red = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
            let _ = runner.state_mut().add_mana_to_pool(P0, red);
        }
        let before = runner.life(P1);
        let channel = channel_ability(&runner, sniper);
        runner
            .activate(sniper, channel)
            .target_player(P1)
            .accept_optional()
            .resolve();
        assert_eq!(before - runner.life(P1), 2);
        assert_eq!(runner.state().objects[&sniper].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().objects[&quest]
                .counters(Reader::Outside)
                .get(&CounterType::Generic("quest".to_string())),
            Some(&1),
            "stolen: {stolen}"
        );
    }
}

/// CR 102.3: "sources you don't control" are a teammate's too.
#[test]
fn energy_field_prevents_a_teammates_damage_but_not_your_own() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let p2 = PlayerId(2);
    // P0 and P1 are a team. P2 stole the teammate's Sniper before.
    for (protected, channeler, stolen) in [(P1, P0, true), (P0, p2, false), (P0, P0, true)] {
        let mut scenario =
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 13167);
        scenario.at_phase(Phase::PreCombatMain);
        let field = scenario
            .add_enchantment_from_oracle(protected, "Energy Field", ENERGY_FIELD)
            .id();
        let own = pyromancer(&mut scenario, P0);
        let zone = if stolen {
            Zone::Battlefield
        } else {
            Zone::Hand
        };
        let sniper = scenario.add_real_card(channeler, "Twinshot Sniper", zone, db);
        let spells = thief_spells(&mut scenario, p2);
        let mut runner = scenario.build();
        if stolen {
            steal_and_return(&mut runner, p2, sniper, spells);
        }

        pass_priority_to(&mut runner, channeler);
        for _ in 0..2 {
            let red = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
            let _ = runner.state_mut().add_mana_to_pool(channeler, red);
        }
        let life = team_life_total(runner.state(), P0);
        let channel = channel_ability(&runner, sniper);
        runner
            .activate(sniper, channel)
            .target_player(protected)
            .resolve();
        assert_eq!(runner.state().objects[&sniper].zone, Zone::Graveyard);
        assert!(runner.state().stack.is_empty());
        if protected == channeler {
            // The discarded card also made its owner sacrifice Energy Field.
            assert_eq!(life - team_life_total(runner.state(), P0), 2);
            assert!(!runner.state().battlefield.contains(&field));
            continue;
        }
        assert_eq!(team_life_total(runner.state(), P0), life);

        // The Pyromancer is P0's: a teammate's source for P1, P0's own for P0.
        pass_priority_to(&mut runner, P0);
        runner.activate(own, 0).target_player(protected).resolve();
        assert!(runner.state().battlefield.contains(&field));
        assert_eq!(
            life - team_life_total(runner.state(), P0),
            i32::from(protected == P0)
        );
    }
}

#[test]
fn quest_for_pure_flame_doubles_damage_from_any_source_you_control() {
    let mut scenario = scenario();
    let mine = pyromancer(&mut scenario, P0);
    let theirs = pyromancer(&mut scenario, P1);
    let rod = rod(&mut scenario);
    let quest = scenario
        .add_enchantment_from_oracle(P0, "Quest for Pure Flame", QUEST_FOR_PURE_FLAME)
        .id();
    scenario.with_counter(quest, CounterType::Generic("quest".to_string()), 4);
    let mut runner = scenario.build();
    runner.activate(quest, 0).resolve();
    assert!(!runner.state().battlefield.contains(&quest));

    assert_eq!(life_lost_to(&mut runner, mine), 2);
    assert_eq!(life_lost_to(&mut runner, rod), 2);

    runner
        .act(GameAction::PassPriority)
        .expect("P1 gets priority");
    let before = runner.life(P0);
    runner.activate(theirs, 0).target_player(P0).resolve();
    assert_eq!(before - runner.life(P0), 1);
}
