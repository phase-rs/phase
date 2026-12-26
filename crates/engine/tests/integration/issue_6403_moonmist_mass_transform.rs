//! Runtime regression for issue #6403: Moonmist's "Transform all Humans" is a
//! non-targeting mass instruction, not a request to choose one Human.
//!
//! Runtime regression for issue #6899: Moonmist's "creatures other than
//! Werewolves and Wolves" scopes the prevention shield's source, so Werewolf and
//! Wolf combat damage is still dealt.

use engine::game::combat::AttackTarget;
use engine::game::game_object::BackFaceData;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle_effect::parse_effect;
use engine::types::ability::{Effect, EffectScope};
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const MOONMIST: &str = "Transform all Humans. Prevent all combat damage that would be dealt this turn by creatures other than Werewolves and Wolves.";

fn attach_transform_back_face(runner: &mut GameRunner, object_id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&object_id)
        .unwrap()
        .back_face = Some(BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: "Back Face".to_string(),
        power: Some(3),
        toughness: Some(3),
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Werewolf".to_string()],
        },
        mana_cost: ManaCost::default(),
        keywords: vec![],
        abilities: vec![],
        trigger_definitions: Default::default(),
        replacement_definitions: Default::default(),
        static_definitions: Default::default(),
        color: vec![ManaColor::Green],
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: vec![],
        casting_options: vec![],
        // CR 712.16: this is a transforming DFC, so the mass resolver may
        // transform it rather than applying CR 701.27c's no-op.
        layout_kind: Some(LayoutKind::Transform),
        parse_warnings: vec![],
    });
}

/// CR 115.10a: Moonmist's "all Humans" identifies a population; it does not
/// use the word "target". The production cast driver receives no target intent
/// here, so a regression back to `EffectScope::Single` stops at TargetSelection
/// instead of resolving. Both Human DFCs then prove the population resolver ran.
#[test]
fn moonmist_cast_transforms_all_humans_without_target_selection() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let human_a = scenario
        .add_creature(P0, "Human A", 2, 2)
        .with_subtypes(vec!["Human"])
        .id();
    let human_b = scenario
        .add_creature(P1, "Human B", 2, 2)
        .with_subtypes(vec!["Human"])
        .id();
    let non_human = scenario
        .add_creature(P1, "Goblin", 2, 2)
        .with_subtypes(vec!["Goblin"])
        .id();
    let single_faced_human = scenario
        .add_creature(P1, "Human C", 2, 2)
        .with_subtypes(vec!["Human"])
        .id();
    let moonmist = scenario
        .add_spell_to_hand_from_oracle(P0, "Moonmist", true, MOONMIST)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    attach_transform_back_face(&mut runner, human_a);
    attach_transform_back_face(&mut runner, human_b);

    let outcome = runner.cast(moonmist).resolve();
    let state = outcome.state();

    assert!(
        state.objects[&human_a].transformed,
        "the controller's Human DFC must transform"
    );
    assert!(
        state.objects[&human_b].transformed,
        "an opponent's Human DFC must also transform"
    );
    assert!(
        !state.objects[&non_human].transformed,
        "a non-Human must stay unchanged"
    );
    assert!(
        !state.objects[&single_faced_human].transformed,
        "a single-faced Human must be a no-op under CR 701.27c"
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Moonmist must resolve without a target-selection prompt"
    );
}

/// CR 712.2 (issue #6403, That's No Moonmist): the sibling card's Oracle text
/// "Transform all artifacts and Phyrexian creatures on their front face." adds a
/// face-state restriction the target parser cannot model. The mass-transform
/// branch consumes "all artifacts and Phyrexian creatures" but leaves " on their
/// front face" unparsed; emitting a supported `scope: All` transform there would
/// silently ignore that restriction and turn over matching back-face permanents
/// CR 712.2 leaves untouched. The parser must strict-fail so the card stays
/// coverage-honestly unsupported (`Effect::Unimplemented`) rather than shipping a
/// silent Transform (whether mass `scope: All` or single `scope: Single`).
///
/// Contrast Moonmist below: "Transform all Humans" fully consumes its population
/// phrase, so it remains a supported mass `scope: All` Transform — the Human
/// typing already implies front face (a transformed back-face Werewolf is no
/// longer a Human and won't match), which is why the fully-parsed phrase needs no
/// separate face guard.
#[test]
fn thats_no_moonmist_front_face_restriction_stays_unimplemented() {
    let supported_population = parse_effect("Transform all artifacts and Phyrexian creatures.");
    assert!(
        matches!(
            supported_population,
            Effect::Transform {
                scope: EffectScope::All,
                ..
            }
        ),
        "the population without the face-state suffix must reach the mass-transform parser; \
         got {supported_population:?}"
    );

    let effect =
        parse_effect("Transform all artifacts and Phyrexian creatures on their front face.");
    assert!(
        matches!(effect, Effect::Unimplemented { .. }),
        "That's No Moonmist's front-face restriction must surface as Unimplemented, \
         not a silent Transform; got {effect:?}"
    );

    let moonmist = parse_effect("Transform all Humans.");
    assert!(
        matches!(
            moonmist,
            Effect::Transform {
                scope: EffectScope::All,
                ..
            }
        ),
        "Moonmist's fully-parsed 'all Humans' population must stay a supported mass \
         transform; got {moonmist:?}"
    );
}

const RAGING_GOBLIN: &str =
    "Haste (This creature can attack and {T} as soon as it comes under your control.)";
const TURN_TO_FROG: &str = "Until end of turn, target creature loses all abilities and becomes a blue Frog with base power and toughness 1/1.";
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";

fn add_moonmist(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Moonmist", true, MOONMIST)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn add_typed_creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    subtype: &str,
    power: i32,
    toughness: i32,
) -> ObjectId {
    scenario
        .add_creature(player, subtype, power, toughness)
        .with_subtypes(vec![subtype])
        .id()
}

/// CR 510.2: declare attackers and blockers through the public actions, then run
/// combat damage. Returns every event emitted from the attack declaration on.
fn fight(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, PlayerId)],
    blocks: &[(ObjectId, ObjectId)],
) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let attacks: Vec<_> = attacks
        .iter()
        .map(|&(attacker, defender)| (attacker, AttackTarget::Player(defender)))
        .collect();
    let mut events = runner
        .declare_attackers(&attacks)
        .expect("declare attackers")
        .events;
    for _ in 0..8 {
        if runner.waiting_for_kind() == "DeclareBlockers" {
            events.extend(
                runner
                    .declare_blockers(blocks)
                    .expect("declare blockers")
                    .events,
            );
            break;
        }
        if runner.state().phase != Phase::DeclareAttackers {
            assert!(
                blocks.is_empty(),
                "the declare-blockers prompt must surface"
            );
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority into the declare-blockers step")
                .events,
        );
    }
    events.extend(runner.combat_damage().events().iter().cloned());
    events
}

/// Total combat damage `source` dealt across `events`.
fn combat_damage_from(events: &[GameEvent], source: ObjectId) -> u32 {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                amount,
                is_combat: true,
                ..
            } if *source_id == source => Some(*amount),
            _ => None,
        })
        .sum()
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .life
}

/// CR 615.1a + CR 615.2 + CR 205.3m (issue #6899): only damage from creatures
/// that are neither Werewolves nor Wolves is prevented, including a Human that
/// Moonmist itself transformed into a Werewolf.
#[test]
fn moonmist_prevents_only_non_werewolf_non_wolf_combat_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let werewolf = add_typed_creature(&mut scenario, P0, "Werewolf", 4, 4);
    let wolf = add_typed_creature(&mut scenario, P0, "Wolf", 2, 2);
    let bear = add_typed_creature(&mut scenario, P0, "Bear", 8, 8);
    let human = add_typed_creature(&mut scenario, P0, "Human", 2, 2);
    let moonmist = add_moonmist(&mut scenario);

    let mut runner = scenario.build();
    attach_transform_back_face(&mut runner, human);
    runner.cast(moonmist).resolve();
    assert!(runner.state().objects[&human].transformed);
    let life_before = life(&runner, P1);

    let events = fight(
        &mut runner,
        &[(werewolf, P1), (wolf, P1), (bear, P1), (human, P1)],
        &[],
    );

    assert_eq!(combat_damage_from(&events, werewolf), 4);
    assert_eq!(combat_damage_from(&events, wolf), 2);
    assert_eq!(combat_damage_from(&events, human), 3);
    assert_eq!(combat_damage_from(&events, bear), 0);
    assert_eq!(life_before - life(&runner, P1), 9);
}

/// CR 609.7b + CR 510.2: the shield rechecks the source whoever controls it and
/// whether the recipient is a player or a creature.
#[test]
fn moonmist_applies_to_blockers_of_either_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = add_typed_creature(&mut scenario, P0, "Bear", 2, 5);
    let werewolf = add_typed_creature(&mut scenario, P0, "Werewolf", 2, 5);
    let wolf = add_typed_creature(&mut scenario, P1, "Wolf", 3, 3);
    let goblin = add_typed_creature(&mut scenario, P1, "Goblin", 1, 4);
    let moonmist = add_moonmist(&mut scenario);

    let mut runner = scenario.build();
    runner.cast(moonmist).resolve();

    let events = fight(
        &mut runner,
        &[(bear, P1), (werewolf, P1)],
        &[(wolf, bear), (goblin, werewolf)],
    );

    let marked = |id: ObjectId| runner.state().objects[&id].damage_marked(Reader::Outside);
    assert_eq!(marked(bear), 3, "a Wolf blocker's damage is dealt");
    assert_eq!(marked(goblin), 2, "a Werewolf attacker's damage is dealt");
    assert_eq!(marked(wolf), 0, "the Bear's damage is prevented");
    assert_eq!(marked(werewolf), 0, "the Goblin's damage is prevented");
    assert_eq!(combat_damage_from(&events, wolf), 3);
    assert_eq!(combat_damage_from(&events, werewolf), 2);
    assert_eq!(combat_damage_from(&events, bear), 0);
    assert_eq!(combat_damage_from(&events, goblin), 0);
}

/// CR 609.7b (Moonmist rulings, 2011-09-22): whether a source is a Werewolf or a
/// Wolf is checked as damage is dealt, not as Moonmist resolves.
#[test]
fn moonmist_rechecks_each_source_when_damage_is_dealt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wolf = add_typed_creature(&mut scenario, P0, "Wolf", 2, 2);
    let frogged = add_typed_creature(&mut scenario, P0, "Wolf", 2, 2);
    let goblin = scenario
        .add_creature_to_hand(P0, "Raging Goblin", 1, 1)
        .from_oracle_text_with_keywords(&["Haste"], RAGING_GOBLIN)
        .with_subtypes(vec!["Goblin", "Berserker"])
        .with_mana_cost(ManaCost::zero())
        .id();
    let frog_spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Turn to Frog", true, TURN_TO_FROG)
        .with_mana_cost(ManaCost::zero())
        .id();
    let moonmist = add_moonmist(&mut scenario);

    let mut runner = scenario.build();
    // CR 205.1a: "becomes a Frog" replaces existing creature types, which the
    // engine recognizes through this vocabulary (loaded from card data in play).
    runner.state_mut().all_creature_types = ["Wolf", "Goblin", "Berserker", "Frog"]
        .map(String::from)
        .to_vec();
    runner.cast(moonmist).resolve();
    runner.cast(goblin).resolve();
    runner.cast(frog_spell).target_object(frogged).resolve();
    assert_eq!(
        runner.state().objects[&frogged].card_types.subtypes,
        vec!["Frog".to_string()]
    );
    let life_before = life(&runner, P1);

    let events = fight(&mut runner, &[(wolf, P1), (frogged, P1), (goblin, P1)], &[]);

    assert!(
        runner.state().objects[&goblin].tapped,
        "the Goblin must have entered the battlefield and attacked"
    );
    assert_eq!(combat_damage_from(&events, wolf), 2);
    assert_eq!(combat_damage_from(&events, goblin), 0);
    assert_eq!(combat_damage_from(&events, frogged), 0);
    assert_eq!(life_before - life(&runner, P1), 2);
}

/// CR 615.1a + CR 510.2: the shield covers combat damage only.
#[test]
fn moonmist_leaves_noncombat_damage_unaffected() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sorcerer = scenario
        .add_creature_from_oracle(P0, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
        .with_subtypes(vec!["Human", "Wizard", "Sorcerer"])
        .id();
    let bear = add_typed_creature(&mut scenario, P0, "Bear", 2, 2);
    let moonmist = add_moonmist(&mut scenario);

    let mut runner = scenario.build();
    runner.cast(moonmist).resolve();

    let ping = runner.activate(sorcerer, 0).target_player(P1).resolve();
    assert_eq!(ping.life_delta(P1), -1);
    let life_before = life(&runner, P1);

    let events = fight(&mut runner, &[(bear, P1)], &[]);

    assert!(runner.state().objects[&bear].tapped, "the Bear must attack");
    assert_eq!(combat_damage_from(&events, bear), 0);
    assert_eq!(life(&runner, P1), life_before);
}

/// CR 514.2: "this turn" prevention ends in the cleanup step.
#[test]
fn moonmist_prevention_ends_with_the_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Plains", "Plains"]);
    scenario.with_library_top(P1, &["Plains", "Plains"]);
    let bear = add_typed_creature(&mut scenario, P0, "Bear", 2, 2);
    let goblin = add_typed_creature(&mut scenario, P1, "Goblin", 1, 4);
    let moonmist = add_moonmist(&mut scenario);

    let mut runner = scenario.build();
    runner.cast(moonmist).resolve();

    let first_turn = fight(&mut runner, &[(bear, P1)], &[]);
    assert!(runner.state().objects[&bear].tapped, "the Bear must attack");
    assert_eq!(combat_damage_from(&first_turn, bear), 0);

    let next_turn = fight(&mut runner, &[(goblin, P0)], &[]);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(combat_damage_from(&next_turn, goblin), 1);
}
