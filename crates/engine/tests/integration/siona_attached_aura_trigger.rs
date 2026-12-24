//! Siona, Captain of the Pyleas: "Whenever an Aura you control becomes attached
//! to a creature you control, create a 1/1 white Human Soldier creature token."
//!
//! CR 701.3a + CR 603.2e: an external-attachment trigger with a filtered
//! attachment (`valid_card`) and a filtered object host (`valid_target`). No row
//! has a later instruction that changes the Aura or its host between the attach
//! and the trigger scan (CR 603.10). The rows follow Siona's printed rulings: the
//! Aura's own continuous effects (control change, type change, ability loss)
//! already apply when the trigger is checked; an opponent's Aura, a host an
//! opponent controls, a player host and a same-host re-attach never trigger; an
//! Aura that enters attached (spell, return, token) or moves onto a creature you
//! control does.

use engine::game::game_object::{AttachTarget, GameObject};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Siona, Captain of the Pyleas (verbatim Oracle text, MTGJSON).
const SIONA: &str = "When Siona enters, look at the top seven cards of your library. You may reveal an Aura card from among them and put it into your hand. Put the rest on the bottom of your library in a random order.\nWhenever an Aura you control becomes attached to a creature you control, create a 1/1 white Human Soldier creature token.";
const SIONA_NAME: &str = "Siona, Captain of the Pyleas";

const HOLY_STRENGTH: &str = "Enchant creature\nEnchanted creature gets +1/+2.";
const CURSE_OF_THE_PIERCED_HEART: &str = "Enchant player\nAt the beginning of enchanted player's upkeep, this Aura deals 1 damage to that player or a planeswalker that player controls.";
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";
const FROGIFY: &str = "Enchant creature\nEnchanted creature loses all abilities and is a blue Frog creature with base power and toughness 1/1. (It loses all other card types and creature types.)";
const ENSOUL_ARTIFACT: &str = "Enchant artifact\nEnchanted artifact is a creature with base power and toughness 5/5 in addition to its other types.";
const IMPRISONED_IN_THE_MOON: &str = "Enchant creature, land, or planeswalker\nEnchanted permanent is a colorless land with \"{T}: Add {C}\" and loses all other card types and abilities.";
const DEAD_WEIGHT: &str = "Enchant creature\nEnchanted creature gets -2/-2.";
const AURA_GRAFT: &str = "Gain control of target Aura that's attached to a permanent. Attach it to another permanent it can enchant.";
const HALVAR: &str = "Creatures you control that are enchanted or equipped have double strike.\nAt the beginning of each combat, you may attach target Aura or Equipment attached to a creature you control to target creature you control.";
const RETETHER: &str = "Return each Aura card from your graveyard to the battlefield. Only creatures can be enchanted this way. (Aura cards that can't enchant a creature on the battlefield remain in your graveyard.)";
const MONSTROUS_RAGE: &str = "Target creature gets +2/+0 until end of turn. Create a Monster Role token attached to it. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1 and has trample.)";
const DARKSTEEL_RELIC: &str =
    "Indestructible (Effects that say \"destroy\" don't destroy this artifact.)";

fn soldiers(runner: &GameRunner, player: PlayerId) -> Vec<&GameObject> {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.is_token
                && object.zone == Zone::Battlefield
                && object.controller == player
                && object.card_types.subtypes.iter().any(|s| s == "Soldier")
        })
        .collect()
}

fn soldier_count(runner: &GameRunner, player: PlayerId) -> usize {
    soldiers(runner, player).len()
}

/// Completion boundary: back in a priority window with nothing left to resolve.
fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must settle into a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "stack must be empty");
}

fn siona_board() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let siona = scenario
        .add_creature_from_oracle(P0, SIONA_NAME, 2, 2, SIONA)
        .as_legendary()
        .id();
    (scenario, siona)
}

/// A free Aura card in `player`'s hand, built from its verbatim Oracle text.
fn add_aura(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    subtypes: Vec<&str>,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand(player, name, false)
        .as_enchantment()
        .with_subtypes(subtypes)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text_with_keywords(&["enchant"], oracle)
        .id()
}

/// A free instant or sorcery in `player`'s hand.
fn add_spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    instant: bool,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, instant, oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// Hand the turn and priority to `player` so it may cast sorcery-speed spells.
fn give_turn_to(runner: &mut GameRunner, player: PlayerId) {
    runner.state_mut().active_player = player;
    runner.state_mut().priority_player = player;
    runner.state_mut().waiting_for = WaitingFor::Priority { player };
}

fn cast_on(runner: &mut GameRunner, spell: ObjectId, host: ObjectId) {
    runner.cast(spell).target_object(host).resolve();
    runner.advance_until_stack_empty();
}

/// S1: an Aura spell you control resolving attached to a creature you control
/// triggers Siona once, creating a 1/1 white Human Soldier.
#[test]
fn aura_spell_attached_to_your_creature_creates_a_soldier() {
    let (mut scenario, _siona) = siona_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        vec!["Aura"],
        HOLY_STRENGTH,
    );
    let mut runner = scenario.build();

    cast_on(&mut runner, aura, bears);

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(bears))
    );
    let tokens = soldiers(&runner, P0);
    assert_eq!(tokens.len(), 1, "one attach, one Soldier");
    let token = tokens[0];
    assert_eq!(token.power(Reader::Outside), Some(1));
    assert_eq!(token.toughness(Reader::Outside), Some(1));
    assert_eq!(token.color, vec![ManaColor::White]);
    assert!(token.card_types.core_types.contains(&CoreType::Creature));
    assert!(token.card_types.subtypes.iter().any(|s| s == "Human"));
}

/// S2: your Aura attached to a creature an opponent controls does not trigger.
#[test]
fn your_aura_on_opponents_creature_does_not_trigger() {
    let (mut scenario, _siona) = siona_board();
    let their_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let aura = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        vec!["Aura"],
        HOLY_STRENGTH,
    );
    let mut runner = scenario.build();

    cast_on(&mut runner, aura, their_bears);

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(their_bears)),
        "reach: the Aura did attach"
    );
    assert_eq!(soldier_count(&runner, P0) + soldier_count(&runner, P1), 0);
}

/// S3: an opponent's Aura attached to your creature does not trigger (the
/// Aura is not one you control).
#[test]
fn opponents_aura_on_your_creature_does_not_trigger() {
    let (mut scenario, _siona) = siona_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = add_aura(
        &mut scenario,
        P1,
        "Holy Strength",
        vec!["Aura"],
        HOLY_STRENGTH,
    );
    let mut runner = scenario.build();
    give_turn_to(&mut runner, P1);

    cast_on(&mut runner, aura, bears);

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(bears)),
        "reach: P1's Aura attached to P0's creature"
    );
    assert_eq!(runner.state().objects[&aura].controller, P1);
    assert_eq!(soldier_count(&runner, P0) + soldier_count(&runner, P1), 0);
}

/// S4 (CR 303.4b): an Aura you control attached to a player (a Curse on
/// yourself) does not trigger — "a creature you control" never describes a
/// player.
#[test]
fn your_curse_attached_to_a_player_does_not_trigger() {
    let (mut scenario, _siona) = siona_board();
    let curse = add_aura(
        &mut scenario,
        P0,
        "Curse of the Pierced Heart",
        vec!["Aura", "Curse"],
        CURSE_OF_THE_PIERCED_HEART,
    );
    let mut runner = scenario.build();

    runner.cast(curse).target_player(P0).resolve();
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(P0)),
        "reach: the Curse attached to its controller"
    );
    assert_eq!(soldier_count(&runner, P0), 0);
}

/// S5 (Siona ruling): an Aura that gives another player control of Siona —
/// that player controls the trigger and gets the Soldier.
#[test]
fn opponent_gaining_control_of_siona_controls_the_trigger() {
    let (mut scenario, siona) = siona_board();
    let control_magic = add_aura(
        &mut scenario,
        P1,
        "Control Magic",
        vec!["Aura"],
        CONTROL_MAGIC,
    );
    let mut runner = scenario.build();
    give_turn_to(&mut runner, P1);

    cast_on(&mut runner, control_magic, siona);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&siona].controller, P1);
    assert_eq!(soldier_count(&runner, P1), 1);
    assert_eq!(soldier_count(&runner, P0), 0);
}

/// S6 (Siona ruling): an Aura that makes Siona lose all abilities attaches to
/// Siona without triggering it.
#[test]
fn aura_removing_sionas_abilities_does_not_trigger() {
    let (mut scenario, siona) = siona_board();
    let frogify = add_aura(&mut scenario, P0, "Frogify", vec!["Aura"], FROGIFY);
    let mut runner = scenario.build();

    cast_on(&mut runner, frogify, siona);

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&frogify].attached_to,
        Some(AttachTarget::Object(siona))
    );
    assert_eq!(soldier_count(&runner, P0), 0);
}

/// S6 reach: the same Aura on another creature, with Siona intact, triggers.
#[test]
fn ability_removing_aura_on_another_creature_still_triggers() {
    let (mut scenario, _siona) = siona_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let frogify = add_aura(&mut scenario, P0, "Frogify", vec!["Aura"], FROGIFY);
    let mut runner = scenario.build();

    cast_on(&mut runner, frogify, bears);

    assert_settled(&runner);
    assert_eq!(soldier_count(&runner, P0), 1);
}

/// S7 (Siona ruling): an Aura that turns a noncreature permanent you control
/// into a creature triggers.
#[test]
fn aura_animating_your_artifact_triggers() {
    let (mut scenario, _siona) = siona_board();
    let relic = scenario
        .add_artifact_from_oracle(P0, "Darksteel Relic", DARKSTEEL_RELIC)
        .id();
    let ensoul = add_aura(
        &mut scenario,
        P0,
        "Ensoul Artifact",
        vec!["Aura"],
        ENSOUL_ARTIFACT,
    );
    let mut runner = scenario.build();

    cast_on(&mut runner, ensoul, relic);

    assert_settled(&runner);
    assert!(runner.state().objects[&relic]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert_eq!(soldier_count(&runner, P0), 1);
}

/// S8 (Siona ruling): an Aura that gives you control of an opponent's
/// creature triggers — the host is read after the Aura's effect applies.
#[test]
fn aura_stealing_opponents_creature_triggers() {
    let (mut scenario, _siona) = siona_board();
    let their_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let control_magic = add_aura(
        &mut scenario,
        P0,
        "Control Magic",
        vec!["Aura"],
        CONTROL_MAGIC,
    );
    let mut runner = scenario.build();

    cast_on(&mut runner, control_magic, their_bears);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&their_bears].controller, P0);
    assert_eq!(soldier_count(&runner, P0), 1);
}

/// S9 (Siona ruling): an Aura that makes your creature stop being a creature
/// does not trigger.
#[test]
fn aura_making_your_creature_a_land_does_not_trigger() {
    let (mut scenario, _siona) = siona_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let moon = add_aura(
        &mut scenario,
        P0,
        "Imprisoned in the Moon",
        vec!["Aura"],
        IMPRISONED_IN_THE_MOON,
    );
    let mut runner = scenario.build();

    cast_on(&mut runner, moon, bears);

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&moon].attached_to,
        Some(AttachTarget::Object(bears)),
        "reach: the Aura attached"
    );
    let host = &runner.state().objects[&bears];
    assert!(host.card_types.core_types.contains(&CoreType::Land));
    assert!(!host.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(soldier_count(&runner, P0), 0);
}

/// S10: an Aura that kills its host as a state-based action still triggered on
/// the attach (the host was a creature you control immediately after it).
#[test]
fn aura_killing_its_host_still_triggers() {
    let (mut scenario, _siona) = siona_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let dead_weight = add_aura(&mut scenario, P0, "Dead Weight", vec!["Aura"], DEAD_WEIGHT);
    let mut runner = scenario.build();

    cast_on(&mut runner, dead_weight, bears);

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&dead_weight].zone, Zone::Graveyard);
    assert_eq!(soldier_count(&runner, P0), 1);
}

/// S11 (Siona ruling): an Aura on the battlefield moving from an opponent's
/// creature onto a creature you control triggers.
#[test]
fn aura_moved_onto_your_creature_triggers() {
    let (mut scenario, _siona) = siona_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let their_bears = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let aura = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        vec!["Aura"],
        HOLY_STRENGTH,
    );
    let graft = add_spell(&mut scenario, P0, "Aura Graft", true, AURA_GRAFT);
    let mut runner = scenario.build();

    cast_on(&mut runner, aura, their_bears);
    assert_eq!(
        soldier_count(&runner, P0),
        0,
        "on P1's creature: no trigger"
    );

    runner.cast(graft).target_object(aura).resolve();
    choose_attach_host(&mut runner, bears);
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(bears))
    );
    assert_eq!(soldier_count(&runner, P0), 1);
}

/// Answer a resolution-time host prompt for an attach effect with `host`.
fn choose_attach_host(runner: &mut GameRunner, host: ObjectId) {
    for _ in 0..4 {
        let target = TargetRef::Object(host);
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => return,
            WaitingFor::TargetSelection { target_slots, .. }
            | WaitingFor::TriggerTargetSelection { target_slots, .. }
                if target_slots
                    .iter()
                    .any(|slot| slot.legal_targets.contains(&target)) =>
            {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("choose the attach host");
            }
            WaitingFor::ReturnAsAuraTarget { legal_targets, .. }
                if legal_targets.contains(&target) =>
            {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("choose the attach host");
            }
            WaitingFor::EffectZoneChoice {
                cards, effect_kind, ..
            } if *effect_kind == EffectKind::Attach && cards.contains(&host) => {
                runner
                    .act(GameAction::SelectCards { cards: vec![host] })
                    .expect("choose the attach host");
            }
            other => panic!("unexpected prompt while choosing the attach host: {other:?}"),
        }
    }
}

/// Halvar board: Halvar, creatures A and B, and Holy Strength cast onto A
/// (one Soldier). Advances to the beginning of combat and answers Halvar's
/// optional trigger with Holy Strength as the Aura and `new_host` as the host.
fn halvar_moves_holy_strength(to_second_creature: bool) -> (GameRunner, ObjectId, ObjectId) {
    let (mut scenario, _siona) = siona_board();
    scenario
        .add_creature_from_oracle(P0, "Halvar, God of Battle", 4, 4, HALVAR)
        .as_legendary();
    let a = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let b = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let aura = add_aura(
        &mut scenario,
        P0,
        "Holy Strength",
        vec!["Aura"],
        HOLY_STRENGTH,
    );
    let mut runner = scenario.build();
    cast_on(&mut runner, aura, a);
    assert_eq!(soldier_count(&runner, P0), 1, "the initial attach to A");

    let new_host = if to_second_creature { b } else { a };
    runner.advance_to_phase(Phase::BeginCombat);
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let slot = &target_slots[selection.current_slot];
                let pick = if slot.legal_targets.contains(&TargetRef::Object(aura)) {
                    aura
                } else {
                    new_host
                };
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(pick)),
                    })
                    .expect("choose Halvar's targets");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Halvar's optional attach");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => runner.advance_until_stack_empty(),
            other => panic!("unexpected prompt during Halvar's trigger: {other:?}"),
        }
    }
    (runner, aura, new_host)
}

/// S12 (Siona ruling): an effect that attaches an Aura to the creature it
/// already enchants does not trigger (CR 701.3b: the Aura does not move).
#[test]
fn reattaching_an_aura_to_its_own_host_does_not_trigger() {
    let (runner, aura, host) = halvar_moves_holy_strength(false);
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert_eq!(soldier_count(&runner, P0), 1, "no second Soldier");
}

/// S12 reach: the same trigger moving the Aura to another creature triggers.
#[test]
fn attaching_an_aura_to_a_different_creature_triggers() {
    let (runner, aura, host) = halvar_moves_holy_strength(true);
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert_eq!(soldier_count(&runner, P0), 2);
}

/// S13a (Siona ruling): an Aura returned from the graveyard attached to a
/// creature you control (not cast) triggers.
#[test]
fn aura_returned_from_graveyard_attached_triggers() {
    let (mut scenario, siona) = siona_board();
    let aura = scenario
        .add_spell_to_graveyard(P0, "Holy Strength", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], HOLY_STRENGTH)
        .id();
    let retether = add_spell(&mut scenario, P0, "Retether", false, RETETHER);
    let mut runner = scenario.build();

    runner.cast(retether).resolve();
    choose_attach_host(&mut runner, siona);
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&aura].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(siona))
    );
    assert_eq!(soldier_count(&runner, P0), 1);
}

/// S13b (Siona ruling): an Aura token created attached to a creature you
/// control (a Role) triggers.
#[test]
fn role_token_created_attached_triggers() {
    let (mut scenario, _siona) = siona_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let rage = add_spell(&mut scenario, P0, "Monstrous Rage", true, MONSTROUS_RAGE);
    let mut runner = scenario.build();

    cast_on(&mut runner, rage, bears);

    assert_settled(&runner);
    let role_attached = runner.state().objects.values().any(|object| {
        object.is_token
            && object.card_types.subtypes.iter().any(|s| s == "Role")
            && object.attached_to == Some(AttachTarget::Object(bears))
    });
    assert!(
        role_attached,
        "reach: the Monster Role is attached to Bears"
    );
    assert_eq!(soldier_count(&runner, P0), 1);
}

/// Siona in hand over a stacked library: the top seven are one Aura, one
/// non-Aura enchantment and five fillers; three more cards sit below them.
/// Casts Siona and returns at the ETB `DigChoice`.
fn cast_siona_over_stacked_library(with_aura: bool) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Below the top seven (added first; each add goes on top).
    let mut below = Vec::new();
    for name in ["Below Three", "Below Two", "Below One"] {
        below.push(scenario.add_card_to_library_top(P0, name));
    }
    for name in ["Filler Five", "Filler Four", "Filler Three", "Filler Two"] {
        scenario.add_card_to_library_top(P0, name);
    }
    scenario
        .add_spell_to_library_top(P0, "Glorious Anthem", false)
        .as_enchantment()
        .from_oracle_text("Creatures you control get +1/+1.");
    let aura = if with_aura {
        scenario
            .add_spell_to_library_top(P0, "Holy Strength", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["enchant"], HOLY_STRENGTH)
            .id()
    } else {
        scenario.add_card_to_library_top(P0, "Filler One")
    };
    scenario.add_card_to_library_top(P0, "Filler Zero");
    let siona = scenario
        .add_creature_to_hand_from_oracle(P0, SIONA_NAME, 2, 2, SIONA)
        .as_legendary()
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(siona).resolve();
    below.reverse();
    (runner, aura, below)
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[0].library.iter().copied().collect()
}

/// S14: Siona's ETB offers only the Aura among the top seven; choosing it puts
/// it into hand and the other six on the bottom, below the formerly-lower cards.
#[test]
fn siona_etb_offers_only_the_aura_and_bottoms_the_rest() {
    let (mut runner, aura, below) = cast_siona_over_stacked_library(true);
    let WaitingFor::DigChoice {
        cards,
        selectable_cards,
        keep_count,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Siona's DigChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 7);
    assert_eq!(selectable_cards, vec![aura], "only the Aura is selectable");
    assert_eq!(keep_count, 1);
    assert!(up_to);

    runner
        .act(GameAction::SelectCards { cards: vec![aura] })
        .expect("reveal the Aura");
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(runner.state().objects[&aura].zone, Zone::Hand);
    let library = library(&runner);
    assert_eq!(library.len(), 9);
    assert_eq!(library[..3], below[..], "the cards below now sit on top");
    let rest: Vec<ObjectId> = cards.into_iter().filter(|&c| c != aura).collect();
    for card in &rest {
        assert!(library[3..].contains(card), "unchosen card on the bottom");
    }
}

/// S14 sibling: choosing nothing puts all seven on the bottom.
#[test]
fn siona_etb_choosing_nothing_bottoms_all_seven() {
    let (mut runner, _aura, below) = cast_siona_over_stacked_library(true);
    let WaitingFor::DigChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected Siona's DigChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline to reveal");
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    let library = library(&runner);
    assert_eq!(library.len(), 10);
    assert_eq!(library[..3], below[..]);
    for card in &cards {
        assert!(library[3..].contains(card));
    }
}

/// S14 sibling: with no Aura among the top seven nothing is selectable, and all
/// seven go to the bottom, below the formerly-lower cards.
#[test]
fn siona_etb_without_an_aura_bottoms_all_seven() {
    let (mut runner, _filler, below) = cast_siona_over_stacked_library(false);
    let WaitingFor::DigChoice {
        cards,
        selectable_cards,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Siona's DigChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 7);
    assert!(selectable_cards.is_empty(), "no Aura: nothing selectable");
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("take nothing");
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert!(
        runner.state().players[0].hand.is_empty(),
        "no card was taken"
    );
    let library = library(&runner);
    assert_eq!(library.len(), 10);
    assert_eq!(library[..3], below[..], "the cards below now sit on top");
}
