//! "This creature gets +1/+1 ... Sacrifice it at the beginning of the next end
//! step": after an activated ability that changes only its own source, "it" is
//! the source (CR 608.2c + CR 603.7c). Every board has three players, and each
//! keeps a bystander creature.

use engine::game::combat::AttackTarget;
use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, ContinuousModification, Duration, Effect, TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const DEATHKNELL_KAMI: &str = "Flying\n{2}: This creature gets +1/+1 until end of turn. Sacrifice it at the beginning of the next end step.\nSoulshift 1 (When this creature dies, you may return target Spirit card with mana value 1 or less from your graveyard to your hand.)";
const CHIMERIC_COILS: &str = "{X}{1}: This artifact becomes an X/X Construct artifact creature. Sacrifice it at the beginning of the next end step.";
const DARK_MAZE: &str = "Defender (This creature can't attack.)\n{0}: This creature can attack this turn as though it didn't have defender. Exile it at the beginning of the next end step.";
const GOBLIN_SKI_PATROL: &str = "{1}{R}: This creature gets +2/+0 and gains flying. Its controller sacrifices it at the beginning of the next end step. Activate only once and only if you control a snow Mountain.";

fn three_players() -> (GameScenario, [ObjectId; 3]) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bystanders = [P0, P1, P2].map(|p| scenario.add_creature(p, "Grizzly Bears", 2, 2).id());
    (scenario, bystanders)
}

fn add_kami(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Deathknell Kami", 0, 1)
        .from_oracle_text_with_keywords(&["Flying", "Soulshift"], DEATHKNELL_KAMI)
        .id()
}

fn add_maze(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Dark Maze", 4, 5)
        .from_oracle_text_with_keywords(&["Defender"], DARK_MAZE)
        .id()
}

fn fund(scenario: &mut GameScenario, mana: &[ManaType]) {
    let pool = mana
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P0, pool);
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_priority(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "expected P0 priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

fn activate(runner: &mut GameRunner, source: ObjectId) {
    let _ = runner.activate(source, 0).resolve();
    assert_priority(runner);
}

/// Pass to the end step, then resolve whatever triggered there.
fn resolve_end_step(runner: &mut GameRunner) {
    for _ in 0..60 {
        if runner.state().phase == Phase::End {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers");
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            other => panic!("unexpected prompt on the way to the end step: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
    assert!(runner.state().delayed_triggers.is_empty());
    assert_priority(runner);
}

fn assert_on_battlefield(runner: &GameRunner, ids: &[ObjectId]) {
    for &id in ids {
        assert_eq!(zone_of(runner, id), Zone::Battlefield, "{id:?}");
    }
}

fn blink(runner: &mut GameRunner, id: ObjectId) {
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), id, Zone::Exile, &mut events);
    move_to_zone(runner.state_mut(), id, Zone::Battlefield, &mut events);
}

fn give_to_p1(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().add_transient_continuous_effect(
        id,
        P1,
        Duration::Permanent,
        TargetFilter::SpecificObject { id },
        vec![ContinuousModification::ChangeController],
        None,
    );
    flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&id].controller, P1);
}

#[test]
fn deathknell_kami_is_sacrificed_at_the_next_end_step() {
    let (mut scenario, bystanders) = three_players();
    let kami = add_kami(&mut scenario);
    fund(&mut scenario, &[ManaType::Colorless; 2]);
    let mut runner = scenario.build();

    activate(&mut runner, kami);
    assert_eq!(
        runner.state().objects[&kami].power(Reader::Outside),
        Some(1)
    );
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    resolve_end_step(&mut runner);
    assert_eq!(zone_of(&runner, kami), Zone::Graveyard);
    assert_on_battlefield(&runner, &bystanders);
}

#[test]
fn chimeric_coils_is_sacrificed_after_becoming_a_creature() {
    let (mut scenario, bystanders) = three_players();
    let coils = scenario
        .add_artifact_from_oracle(P0, "Chimeric Coils", CHIMERIC_COILS)
        .id();
    fund(&mut scenario, &[ManaType::Colorless; 4]);
    let mut runner = scenario.build();

    let _ = runner.activate(coils, 0).x(3).resolve();
    assert_priority(&runner);
    let obj = &runner.state().objects[&coils];
    assert!(obj.card_types.core_types.contains(&CoreType::Creature));
    assert!(obj.card_types.core_types.contains(&CoreType::Artifact));
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(3))
    );

    resolve_end_step(&mut runner);
    assert_eq!(zone_of(&runner, coils), Zone::Graveyard);
    assert_on_battlefield(&runner, &bystanders);
}

/// CR 704.5f: a 0/0 Coils dies at once, so the delayed sacrifice finds nothing.
#[test]
fn chimeric_coils_with_x_zero_leaves_nothing_for_the_end_step() {
    let (mut scenario, bystanders) = three_players();
    let coils = scenario
        .add_artifact_from_oracle(P0, "Chimeric Coils", CHIMERIC_COILS)
        .id();
    fund(&mut scenario, &[ManaType::Colorless]);
    let mut runner = scenario.build();

    let _ = runner.activate(coils, 0).x(0).resolve();
    assert_priority(&runner);
    assert_eq!(zone_of(&runner, coils), Zone::Graveyard);

    resolve_end_step(&mut runner);
    assert_eq!(zone_of(&runner, coils), Zone::Graveyard);
    assert_on_battlefield(&runner, &bystanders);
}

/// Regression guard: Dark Maze is also exiled without the parser binding.
#[test]
fn dark_maze_attacks_and_is_exiled_only_if_activated() {
    let (mut scenario, bystanders) = three_players();
    let maze = add_maze(&mut scenario);
    let mut runner = scenario.build();

    activate(&mut runner, maze);
    for _ in 0..20 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    runner
        .declare_attackers(&[(maze, AttackTarget::Player(P1))])
        .expect("Dark Maze may attack");
    resolve_end_step(&mut runner);
    assert_eq!(zone_of(&runner, maze), Zone::Exile);
    assert_on_battlefield(&runner, &bystanders);

    let (mut scenario, _) = three_players();
    let idle = add_maze(&mut scenario);
    let mut runner = scenario.build();
    resolve_end_step(&mut runner);
    assert_on_battlefield(&runner, &[idle]);
}

#[test]
fn goblin_ski_patrol_is_sacrificed() {
    let (mut scenario, bystanders) = three_players();
    let patrol = scenario
        .add_creature_from_oracle(P0, "Goblin Ski Patrol", 1, 1, GOBLIN_SKI_PATROL)
        .id();
    scenario
        .add_land(P0, "Snow-Covered Mountain")
        .as_snow()
        .with_subtypes(vec!["Mountain"]);
    fund(&mut scenario, &[ManaType::Red, ManaType::Colorless]);
    let mut runner = scenario.build();

    activate(&mut runner, patrol);
    assert_eq!(
        runner.state().objects[&patrol].power(Reader::Outside),
        Some(3)
    );

    resolve_end_step(&mut runner);
    assert_eq!(zone_of(&runner, patrol), Zone::Graveyard);
    assert_on_battlefield(&runner, &bystanders);
}

/// CR 400.7: a Kami that left and came back with the ability on the stack is a
/// new object.
#[test]
fn a_kami_blinked_before_resolution_stays() {
    let (mut scenario, bystanders) = three_players();
    let kami = add_kami(&mut scenario);
    fund(&mut scenario, &[ManaType::Colorless; 2]);
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: kami,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Deathknell Kami");
    assert_eq!(runner.state().stack.len(), 1);
    blink(&mut runner, kami);
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    resolve_end_step(&mut runner);
    assert_on_battlefield(&runner, &[kami]);
    assert_on_battlefield(&runner, &bystanders);
}

/// CR 400.7 + CR 603.7c: the same after the ability resolved.
#[test]
fn a_kami_blinked_after_resolution_stays() {
    let (mut scenario, bystanders) = three_players();
    let kami = add_kami(&mut scenario);
    fund(&mut scenario, &[ManaType::Colorless; 2]);
    let mut runner = scenario.build();

    activate(&mut runner, kami);
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    blink(&mut runner, kami);

    resolve_end_step(&mut runner);
    assert_on_battlefield(&runner, &[kami]);
    assert_on_battlefield(&runner, &bystanders);
}

/// CR 603.7e + CR 701.21a: P0 controls the delayed ability and can't sacrifice
/// a permanent P1 controls. Exile has no such limit.
#[test]
fn after_a_control_change_kami_stays_and_dark_maze_is_exiled() {
    let (mut scenario, bystanders) = three_players();
    let kami = add_kami(&mut scenario);
    fund(&mut scenario, &[ManaType::Colorless; 2]);
    let mut runner = scenario.build();
    activate(&mut runner, kami);
    give_to_p1(&mut runner, kami);
    resolve_end_step(&mut runner);
    assert_on_battlefield(&runner, &[kami]);
    assert_eq!(runner.state().objects[&kami].controller, P1);
    assert_on_battlefield(&runner, &bystanders);

    let (mut scenario, bystanders) = three_players();
    let maze = add_maze(&mut scenario);
    let mut runner = scenario.build();
    activate(&mut runner, maze);
    give_to_p1(&mut runner, maze);
    resolve_end_step(&mut runner);
    assert_eq!(zone_of(&runner, maze), Zone::Exile);
    assert_on_battlefield(&runner, &bystanders);
}

/// CR 603.7a: each activation makes its own delayed trigger; only the first
/// finds the Kami.
#[test]
fn three_activations_sacrifice_only_the_kami() {
    let (mut scenario, bystanders) = three_players();
    let kami = add_kami(&mut scenario);
    let other = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    fund(&mut scenario, &[ManaType::Colorless; 6]);
    let mut runner = scenario.build();

    for _ in 0..3 {
        activate(&mut runner, kami);
    }
    let obj = &runner.state().objects[&kami];
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(4))
    );
    assert_eq!(runner.state().delayed_triggers.len(), 3);

    resolve_end_step(&mut runner);
    assert_eq!(zone_of(&runner, kami), Zone::Graveyard);
    assert_on_battlefield(&runner, &[other]);
    assert_on_battlefield(&runner, &bystanders);
}

/// SHAPE: the target of the first delayed payload in the card's first ability,
/// or first trigger.
fn delayed_payload_target(text: &str, name: &str, card_type: &str) -> TargetFilter {
    let parsed = parse_oracle_text(text, name, &[], &[card_type.to_string()], &[]);
    let head: &AbilityDefinition = parsed
        .abilities
        .first()
        .or_else(|| parsed.triggers.first().and_then(|t| t.execute.as_deref()))
        .expect("an ability or a trigger");
    std::iter::successors(Some(head), |def| def.sub_ability.as_deref())
        .find_map(|def| match def.effect.as_ref() {
            Effect::CreateDelayedTrigger { effect, .. } => effect.effect.target_filter().cloned(),
            _ => None,
        })
        .expect("a delayed trigger in the chain")
}

/// SHAPE: another object, or a trigger, keeps the delayed payload's anaphor.
#[test]
fn only_a_source_antecedent_outside_a_trigger_is_rebound() {
    assert_eq!(
        delayed_payload_target(CHIMERIC_COILS, "Chimeric Coils", "Artifact"),
        TargetFilter::SelfRef
    );
    for (name, card_type, text) in [
        (
            "Anzrag's Rampage",
            "Sorcery",
            "Destroy all artifacts you don't control, then exile the top X cards of your library, where X is the number of artifacts that were put into graveyards from the battlefield this turn. You may put a creature card exiled this way onto the battlefield. It gains haste. Return it to your hand at the beginning of the next end step.",
        ),
        (
            "Wake to Slaughter",
            "Sorcery",
            "Choose up to two target creature cards in your graveyard. An opponent chooses one of them. Return that card to your hand. Return the other to the battlefield under your control. It gains haste. Exile it at the beginning of the next end step.\nFlashback {4}{B}{R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
        ),
        (
            "Celestial Sword",
            "Artifact",
            "{3}, {T}: Target creature you control gets +3/+3 until end of turn. Its controller sacrifices it at the beginning of the next end step.",
        ),
        (
            "Attack-in-the-Box",
            "Creature",
            "Whenever this creature attacks, you may have it get +4/+0 until end of turn. If you do, sacrifice it at the beginning of the next end step.",
        ),
    ] {
        // Celestial Sword's "its controller" may stand beside the anaphor.
        let target = delayed_payload_target(text, name, card_type);
        let names_parent = match &target {
            TargetFilter::And { filters } => filters.contains(&TargetFilter::ParentTarget),
            other => *other == TargetFilter::ParentTarget,
        };
        assert!(names_parent, "{name}: {target:?}");
    }
}
