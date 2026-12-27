//! CR 702.1d: "with [keyword ability]" names every ability with that keyword,
//! whatever its number or cost. All cards here use verbatim printed text.

use crate::support::{arcbound_hybrid, arcbound_worker, ornithopter, p1p1, ORNITHOPTER};
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const ARCBOUND_OVERSEER: &str = "At the beginning of your upkeep, put a +1/+1 counter on each creature you control with modular.\nModular 6 (This creature enters with six +1/+1 counters on it. When it dies, you may put its +1/+1 counters on target artifact creature.)";
const BLASTER_COMBAT_DJ: &str = "More Than Meets the Eye {1}{R}{G} (You may cast this card converted for {1}{R}{G}.)\nOther nontoken artifact creatures and Vehicles you control have modular 1. (They enter with an additional +1/+1 counter on them. When they die, you may put their +1/+1 counters on target artifact creature.)\nWhenever you put one or more +1/+1 counters on Blaster, convert it.";
const PARALLAX_INHIBITOR: &str = "{1}, {T}, Sacrifice this artifact: Put a fade counter on each permanent with fading you control.";
const BLASTODERM: &str = "Shroud (This creature can't be the target of spells or abilities.)\nFading 3 (This creature enters with three fade counters on it. At the beginning of your upkeep, remove a fade counter from it. If you can't, sacrifice it.)";
const BLADE_OF_THE_SWARM: &str = "When this creature enters, choose one \u{2014}\n\u{2022} Put two +1/+1 counters on this creature.\n\u{2022} Put target exiled card with warp on the bottom of its owner's library.";
const BYGONE_COLOSSUS: &str = "Warp {3} (You may cast this card from your hand for its warp cost. Exile this creature at the beginning of the next end step, then you may cast it from exile on a later turn.)";
const BOMAT_COURIER: &str = "Haste\nWhenever this creature attacks, exile the top card of your library face down. (You can't look at it.)\n{R}, Discard your hand, Sacrifice this creature: Put all cards exiled with this creature into their owners' hands.";
const JACOB_FRYE: &str = "Partner with Evie Frye (When this creature enters, target player may put Evie into their hand from their library, then shuffle.)\nWhenever one or more Assassins you control deal combat damage to a player, exile up to one target Assassin card or card with freerunning from your graveyard. If you do, copy it. You may cast the copy.";
const EAGLE_VISION: &str = "Freerunning {1}{U} (You may cast this spell for its freerunning cost if you dealt combat damage to a player this turn with an Assassin or commander.)\nDraw three cards.";
const ROYAL_ASSASSIN: &str = "{T}: Destroy target tapped creature.";

fn arcbound_overseer(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    let overseer = scenario
        .add_creature(player, "Arcbound Overseer", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Golem"])
        .with_mana_cost(ManaCost::generic(8))
        .from_oracle_text_with_keywords(&["Modular"], ARCBOUND_OVERSEER)
        .id();
    scenario.with_counter(overseer, CounterType::Plus1Plus1, 6);
    overseer
}

fn blastoderm(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    let blastoderm = scenario
        .add_creature(player, "Blastoderm", 5, 5)
        .with_subtypes(vec!["Beast"])
        .from_oracle_text_with_keywords(&["Fading", "Shroud"], BLASTODERM)
        .id();
    scenario.with_counter(blastoderm, CounterType::Fade, 3);
    blastoderm
}

fn eagle_vision_in_graveyard(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_graveyard(player, "Eagle Vision", false)
        .from_oracle_text_with_keywords(&["Freerunning"], EAGLE_VISION)
        .id()
}

fn fade_counters(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Fade)
        .copied()
        .unwrap_or_default()
}

/// The object targets offered by the pending triggered ability's only slot,
/// passing priority until it asks for them. Modal prompts take `mode`.
fn offered_trigger_targets(runner: &mut GameRunner, mode: Option<usize>) -> Vec<ObjectId> {
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1, "one target slot");
                let mut targets: Vec<ObjectId> = target_slots[0]
                    .legal_targets
                    .iter()
                    .map(|target| match target {
                        TargetRef::Object(id) => *id,
                        other => panic!("expected an object target, got {other:?}"),
                    })
                    .collect();
                targets.sort_unstable();
                return targets;
            }
            WaitingFor::AbilityModeChoice { .. } => {
                let index = mode.expect("a modal prompt needs a mode");
                runner
                    .act(GameAction::SelectModes {
                        indices: vec![index],
                    })
                    .expect("the mode is legal");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("expected a trigger target prompt, got {other:?}"),
        }
    }
    panic!("no trigger target prompt appeared");
}

// CR 702.1d + CR 702.43a: "with modular" covers modular 6, 2 and 1 alike.
// CR 109.5 + CR 603.2b: the ability triggers when its controller's upkeep begins.
#[test]
fn arcbound_overseer_upkeep_counters_each_own_modular_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let overseer = arcbound_overseer(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let worker = arcbound_worker(&mut scenario, P0, 1);
    let thopter = ornithopter(&mut scenario, P0);
    let opposing_worker = arcbound_worker(&mut scenario, P1, 1);
    let mut runner = scenario.build();

    runner.advance_to_upkeep();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        [overseer, hybrid, worker, thopter, opposing_worker].map(|id| p1p1(runner.state(), id)),
        [7, 3, 2, 0, 1]
    );
}

// CR 702.1d: a granted modular ability counts like a printed one.
#[test]
fn arcbound_overseer_counts_modular_granted_by_blaster() {
    for (blaster_present, expected) in [(true, 1), (false, 0)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        let overseer = arcbound_overseer(&mut scenario, P0);
        let thopter = ornithopter(&mut scenario, P0);
        if blaster_present {
            scenario
                .add_creature(P0, "Blaster, Combat DJ", 3, 3)
                .as_artifact_creature()
                .as_legendary()
                .with_subtypes(vec!["Robot"])
                .from_oracle_text_with_keywords(&["More Than Meets the Eye"], BLASTER_COMBAT_DJ);
        }
        let mut runner = scenario.build();

        runner.advance_to_upkeep();
        runner.advance_until_stack_empty();

        assert_eq!(p1p1(runner.state(), overseer), 7);
        assert_eq!(
            p1p1(runner.state(), thopter),
            expected,
            "Blaster present: {blaster_present}"
        );
    }
}

// CR 109.5: "your upkeep" means the upkeep of the player who controlled Arcbound
// Overseer when the ability would trigger.
#[test]
fn arcbound_overseer_does_not_trigger_on_opponents_upkeep() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    let overseer = arcbound_overseer(&mut scenario, P0);
    let worker = arcbound_worker(&mut scenario, P0, 1);
    let mut runner = scenario.build();

    runner.advance_to_upkeep();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(
        [overseer, worker].map(|id| p1p1(runner.state(), id)),
        [6, 1]
    );
}

// CR 702.1d + CR 702.32a: "with fading" covers fading of any number.
#[test]
fn parallax_inhibitor_counters_each_own_fading_permanent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let inhibitor = scenario
        .add_artifact_from_oracle(P0, "Parallax Inhibitor", PARALLAX_INHIBITOR)
        .id();
    let own = blastoderm(&mut scenario, P0);
    let thopter = ornithopter(&mut scenario, P0);
    let opposing = blastoderm(&mut scenario, P1);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();

    runner.activate(inhibitor, 0).resolve();

    assert_eq!(
        [own, thopter, opposing].map(|id| fade_counters(&runner, id)),
        [4, 0, 3]
    );
}

// CR 702.1d + CR 115.1d: the target is an exiled card with a warp ability, in
// any player's ownership, whether or not a warp ability exiled it.
#[test]
fn blade_of_the_swarm_targets_only_exiled_cards_with_warp() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blade = scenario
        .add_creature_to_hand_from_oracle(P0, "Blade of the Swarm", 3, 1, BLADE_OF_THE_SWARM)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 3,
        })
        .id();
    let [own, opposing] = [P0, P1].map(|player| {
        scenario
            .add_creature_to_exile(player, "Bygone Colossus", 9, 9)
            .as_artifact_creature()
            .from_oracle_text_with_keywords(&["Warp"], BYGONE_COLOSSUS)
            .id()
    });
    scenario
        .add_creature_to_exile(P1, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    runner.cast(blade).commit();

    assert_eq!(
        offered_trigger_targets(&mut runner, Some(1)),
        vec![own, opposing]
    );
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(opposing)],
        })
        .expect("a card with warp is a legal target");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&opposing].zone, Zone::Library);
    assert_eq!(runner.state().objects[&own].zone, Zone::Exile);
}

// CR 406.3a: a card exiled face down has no characteristics, so it isn't a card
// with warp.
#[test]
fn blade_of_the_swarm_cannot_target_a_card_exiled_face_down() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let courier = scenario
        .add_creature(P1, "Bomat Courier", 1, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .from_oracle_text_with_keywords(&["Haste"], BOMAT_COURIER)
        .id();
    let hidden = scenario
        .add_creature_to_library_top(P1, "Bygone Colossus", 9, 9)
        .as_artifact_creature()
        .from_oracle_text_with_keywords(&["Warp"], BYGONE_COLOSSUS)
        .id();
    // Two face-up cards, since a lone legal target is chosen without a prompt.
    let face_up = [P0, P1].map(|player| {
        scenario
            .add_creature_to_exile(player, "Bygone Colossus", 9, 9)
            .as_artifact_creature()
            .from_oracle_text_with_keywords(&["Warp"], BYGONE_COLOSSUS)
            .id()
    });
    // P0's draw for the turn after the attack.
    scenario.with_library_top(P0, &["Ornithopter"]);
    let blade = scenario
        .add_creature_to_hand_from_oracle(P0, "Blade of the Swarm", 3, 1, BLADE_OF_THE_SWARM)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 3,
        })
        .id();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(courier, AttackTarget::Player(P0))])
        .expect("Bomat Courier attacks");
    runner.resolve_top();
    let exiled = &runner.state().objects[&hidden];
    assert_eq!((exiled.zone, exiled.face_down), (Zone::Exile, true));

    for _ in 0..40 {
        let state = runner.state();
        if (state.active_player, state.phase) == (P0, Phase::PreCombatMain) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("players pass until P0's main phase");
    }
    assert_eq!(
        (runner.state().active_player, runner.state().phase),
        (P0, Phase::PreCombatMain)
    );
    runner.cast(blade).commit();

    assert_eq!(offered_trigger_targets(&mut runner, Some(1)), face_up);
}

// CR 702.1d + CR 115.1d: only the exile clause's targets are checked; "copy it.
// You may cast the copy." is a separate misparse.
#[test]
fn jacob_frye_exile_targets_need_freerunning_or_assassin() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jacob = scenario
        .add_creature(P0, "Jacob Frye", 3, 2)
        .as_legendary()
        .with_subtypes(vec!["Human", "Assassin"])
        .from_oracle_text_with_keywords(&["Partner with"], JACOB_FRYE)
        .id();
    let vision = eagle_vision_in_graveyard(&mut scenario, P0);
    let assassin = scenario
        .add_creature_to_graveyard(P0, "Royal Assassin", 1, 1)
        .with_subtypes(vec!["Human", "Assassin"])
        .from_oracle_text(ROYAL_ASSASSIN)
        .id();
    scenario
        .add_creature_to_graveyard(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER);
    eagle_vision_in_graveyard(&mut scenario, P1);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(jacob, AttackTarget::Player(P1))])
        .expect("Jacob Frye attacks");
    runner.combat_damage();

    assert_eq!(
        offered_trigger_targets(&mut runner, None),
        vec![vision, assassin]
    );
}
