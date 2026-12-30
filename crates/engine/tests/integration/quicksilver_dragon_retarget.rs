//! Quicksilver Dragon and Meddle: "If target spell has only one target and that target is
//! [this creature / a creature], change that spell's target to another creature."
//!
//! Any spell is a legal target. The count (CR 115.9a) and the current target (CR 115.9b) are read
//! on resolution, and the new target is chosen among the spell's own legal targets (CR 115.7a).
//!
//! Every card is a printed one with its verbatim Oracle text. Spells cost {0} here.
//!
//! `EffectResolved { kind: ChangeTargets }` tells two outcomes with an unchanged target apart: it is
//! emitted when the instruction was followed and nothing could change, and it is absent when the
//! condition was false. It is also absent while a choice is open, so each such test checks for that.

use engine::ai_support::candidate_actions;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    Effect, EffectKind, FilterProp, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, NewTargetRestriction, PersistedGameState,
    PersistedRestoreFinalization, RetargetScope, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const QUICKSILVER_DRAGON: &str = "Flying\n{U}: If target spell has only one target and that target is this creature, change that spell's target to another creature.\nMorph {4}{U} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";
const MEDDLE: &str = "If target spell has only one target and that target is a creature, change that spell's target to another creature.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SEEDS_OF_STRENGTH: &str = "Target creature gets +1/+1 until end of turn.\nTarget creature gets +1/+1 until end of turn.\nTarget creature gets +1/+1 until end of turn.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const PACIFISM: &str = "Enchant creature\nEnchanted creature can't attack or block.";
const GLADECOVER_SCOUT: &str =
    "Hexproof (This creature can't be the target of spells or abilities your opponents control.)";

fn table(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// P0's Quicksilver Dragon, with {U} to activate it.
fn add_dragon(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    scenario
        .add_creature(P0, "Quicksilver Dragon", 5, 5)
        .from_oracle_text_with_keywords(&["Flying", "Morph"], QUICKSILVER_DRAGON)
        .id()
}

fn add_bears(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Grizzly Bears", 2, 2).id()
}

fn add_courser(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Centaur Courser", 3, 3).id()
}

fn add_mastodon(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Siege Mastodon", 3, 5).id()
}

fn add_instant(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, oracle)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn add_bolt(scenario: &mut GameScenario) -> ObjectId {
    add_instant(scenario, P1, "Lightning Bolt", LIGHTNING_BOLT)
}

/// The built scenario with P1 active and holding priority.
fn p1_priority(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner
}

fn on_stack(state: &GameState, id: ObjectId) -> bool {
    state.stack.iter().any(|entry| entry.id == id)
}

/// The targets chosen for the spell or ability `id`, which is on the stack.
fn targets_of(runner: &GameRunner, id: ObjectId) -> Vec<TargetRef> {
    let ability = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == id)
        .and_then(|entry| entry.ability())
        .expect("the spell is still on the stack");
    declared_targets_in_chain(ability)
}

/// Passes priority until `player` holds it, resolving nothing.
fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    let on_the_stack = runner.state().stack.len();
    for _ in 0..4 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
                assert_eq!(runner.state().stack.len(), on_the_stack);
            }
            ref other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("{player:?} never got priority");
}

/// P0 activates Quicksilver Dragon's ability targeting `spell`. Returns the ability on the stack.
fn activate_dragon(runner: &mut GameRunner, dragon: ObjectId, spell: ObjectId) -> ObjectId {
    pass_to(runner, P0);
    let ability_index = runner.state().objects[&dragon]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::ChangeTargets { .. }))
        .expect("the Dragon's ability changes a target");
    runner
        .act(GameAction::ActivateAbility {
            source_id: dragon,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("any spell is a legal target");
    for _ in 0..4 {
        match runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(spell)),
                    })
                    .expect("target the spell");
            }
            WaitingFor::Priority { .. } => break,
            ref other => panic!("unexpected prompt {other:?}"),
        }
    }
    let ability = runner.state().stack.back().expect("the ability").id;
    assert_ne!(ability, spell, "the ability is above the spell");
    assert_eq!(targets_of(runner, ability), [TargetRef::Object(spell)]);
    ability
}

/// Passes priority until the stack entry `id` has resolved or asks for the new target. Returns the
/// events of those passes.
fn resolve(runner: &mut GameRunner, id: ObjectId) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..16 {
        let state = runner.state();
        if retarget_open(state) || !on_stack(state, id) {
            return events;
        }
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt {:?}",
            state.waiting_for
        );
        let passed = runner.act(GameAction::PassPriority).expect("pass priority");
        events.extend(passed.events);
    }
    panic!("{id:?} never resolved");
}

fn retarget_open(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::RetargetChoice { .. })
}

/// The sources of the finished "change that spell's target" instructions.
fn finished_retargets(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EffectResolved {
                kind: EffectKind::ChangeTargets,
                source_id,
                ..
            } => Some(*source_id),
            _ => None,
        })
        .collect()
}

/// Resolves `changer`, which must leave the targets of `spell` as they are without asking anything.
/// `followed` is the source whose instruction was followed to its end, or `None` when the condition
/// was false.
fn assert_target_unchanged(
    runner: &mut GameRunner,
    changer: ObjectId,
    spell: ObjectId,
    followed: Option<ObjectId>,
) {
    let before = targets_of(runner, spell);
    assert!(on_stack(runner.state(), changer), "reach guard");
    let events = resolve(runner, changer);
    assert!(
        !retarget_open(runner.state()),
        "nothing to choose, got {:?}",
        runner.state().waiting_for
    );
    assert!(!on_stack(runner.state(), changer), "it has resolved");
    assert_eq!(
        finished_retargets(&events),
        followed.into_iter().collect::<Vec<_>>(),
        "whether the instruction was followed"
    );
    assert_eq!(targets_of(runner, spell), before);
}

/// Resolves `changer`, which must change the one target of `spell` to `new_target` without asking.
fn assert_target_becomes(
    runner: &mut GameRunner,
    changer: ObjectId,
    source: ObjectId,
    spell: ObjectId,
    new_target: ObjectId,
) {
    assert_ne!(targets_of(runner, spell), [TargetRef::Object(new_target)]);
    let events = resolve(runner, changer);
    assert!(
        !retarget_open(runner.state()),
        "one candidate leaves nothing to choose, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(finished_retargets(&events), [source]);
    assert_eq!(targets_of(runner, spell), [TargetRef::Object(new_target)]);
}

fn sorted(mut targets: Vec<TargetRef>) -> Vec<TargetRef> {
    targets.sort_by_key(|target| format!("{target:?}"));
    targets
}

fn objects<const N: usize>(ids: [ObjectId; N]) -> Vec<TargetRef> {
    sorted(ids.map(TargetRef::Object).to_vec())
}

/// What P0's open choice offers as the one new target.
fn offered(state: &GameState) -> Vec<TargetRef> {
    let WaitingFor::RetargetChoice {
        player,
        scope,
        slot_pools,
        legal_new_targets,
        ..
    } = &state.waiting_for
    else {
        panic!("expected the choice, got {:?}", state.waiting_for);
    };
    assert_eq!((*player, scope), (P0, &RetargetScope::Single));
    let [pool] = slot_pools.as_slice() else {
        panic!("one target, one pool: {slot_pools:?}");
    };
    assert_eq!(pool, legal_new_targets);
    sorted(pool.clone())
}

fn restriction(state: &GameState) -> Option<&NewTargetRestriction> {
    match &state.waiting_for {
        WaitingFor::RetargetChoice { new_target, .. } => new_target.as_ref(),
        other => panic!("expected the choice, got {other:?}"),
    }
}

fn pick(target: TargetRef) -> GameAction {
    GameAction::RetargetSpell {
        new_targets: vec![Some(target)],
    }
}

fn assert_refused(runner: &mut GameRunner, target: TargetRef) {
    let before = runner.state().waiting_for.clone();
    assert!(runner.act(pick(target.clone())).is_err(), "{target:?}");
    assert_eq!(runner.state().waiting_for, before, "{target:?}");
}

fn damage(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

/// P1's Lightning Bolt targets the Dragon; P0 controls the Dragon and Grizzly Bears, P1 controls
/// Centaur Courser. The Dragon's ability has asked P0 for the new target.
struct Choice {
    runner: GameRunner,
    dragon: ObjectId,
    bolt: ObjectId,
    bears: ObjectId,
    courser: ObjectId,
}

fn open_choice() -> Choice {
    let mut scenario = table(2);
    let dragon = add_dragon(&mut scenario);
    let bears = add_bears(&mut scenario, P0);
    let courser = add_courser(&mut scenario, P1);
    let bolt = add_bolt(&mut scenario);
    let mut runner = p1_priority(scenario);
    runner.cast(bolt).target_object(dragon).commit();
    let ability = activate_dragon(&mut runner, dragon, bolt);
    let events = resolve(&mut runner, ability);
    assert_eq!(finished_retargets(&events), [], "P0 has yet to choose");
    Choice {
        runner,
        dragon,
        bolt,
        bears,
        courser,
    }
}

/// CR 608.2c + CR 115.7a: the condition holds, and one other creature is left to choose.
#[test]
fn the_only_other_creature_becomes_the_target() {
    let mut scenario = table(2);
    let dragon = add_dragon(&mut scenario);
    let mastodon = add_mastodon(&mut scenario, P1);
    let bolt = add_bolt(&mut scenario);
    let mut runner = p1_priority(scenario);
    runner.cast(bolt).target_object(dragon).commit();
    let ability = activate_dragon(&mut runner, dragon, bolt);

    assert_target_becomes(&mut runner, ability, dragon, bolt, mastodon);

    resolve(&mut runner, bolt);
    assert_eq!((damage(&runner, mastodon), damage(&runner, dragon)), (3, 0));
}

/// CR 115.1c + CR 608.2c: a spell aimed at something else is a legal target of the ability, and the
/// condition is false when the ability resolves. Two other creatures would be there to choose.
#[test]
fn a_spell_that_targets_something_else_keeps_its_target() {
    for at_player in [false, true] {
        let mut scenario = table(2);
        let dragon = add_dragon(&mut scenario);
        let bears = add_bears(&mut scenario, P0);
        add_courser(&mut scenario, P1);
        let bolt = add_bolt(&mut scenario);
        let mut runner = p1_priority(scenario);
        let expected = if at_player {
            runner.cast(bolt).target_player(P0).commit();
            TargetRef::Player(P0)
        } else {
            runner.cast(bolt).target_object(bears).commit();
            TargetRef::Object(bears)
        };
        assert_eq!(targets_of(&runner, bolt), [expected]);
        let ability = activate_dragon(&mut runner, dragon, bolt);

        assert_target_unchanged(&mut runner, ability, bolt, None);
    }
}

/// CR 115.9a: Seeds of Strength chose the Dragon three times, so it has three targets.
#[test]
fn a_spell_that_targets_the_dragon_three_times_has_more_than_one_target() {
    let mut scenario = table(2);
    let dragon = add_dragon(&mut scenario);
    add_bears(&mut scenario, P0);
    let seeds = add_instant(&mut scenario, P1, "Seeds of Strength", SEEDS_OF_STRENGTH);
    let mut runner = p1_priority(scenario);
    let card_id = runner.state().objects[&seeds].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: seeds,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Seeds of Strength");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(dragon); 3],
        })
        .expect("target the Dragon three times");
    assert_eq!(
        targets_of(&runner, seeds),
        vec![TargetRef::Object(dragon); 3]
    );
    let ability = activate_dragon(&mut runner, dragon, seeds);

    assert_target_unchanged(&mut runner, ability, seeds, None);
}

/// CR 115.9b: a target that left the battlefield is ignored, so it isn't "this creature".
#[test]
fn a_dragon_that_left_in_response_is_no_longer_the_target() {
    let mut scenario = table(2);
    let dragon = add_dragon(&mut scenario);
    add_bears(&mut scenario, P0);
    let bolt = add_bolt(&mut scenario);
    let unsummon = add_instant(&mut scenario, P1, "Unsummon", UNSUMMON);
    let mut runner = p1_priority(scenario);
    runner.cast(bolt).target_object(dragon).commit();
    let ability = activate_dragon(&mut runner, dragon, bolt);
    pass_to(&mut runner, P1);
    runner.cast(unsummon).target_object(dragon).commit();
    resolve(&mut runner, unsummon);
    assert_eq!(runner.state().objects[&dragon].zone, Zone::Hand);

    assert_target_unchanged(&mut runner, ability, bolt, None);
}

/// Meddle asks for "a creature", so any creature will do and a player won't. "Only works on spells
/// with a single target, where that target is a creature." (Meddle ruling)
#[test]
fn meddle_changes_a_spell_that_targets_a_creature_and_not_a_player() {
    for at_player in [false, true] {
        let mut scenario = table(2);
        let bears = add_bears(&mut scenario, P0);
        let courser = add_courser(&mut scenario, P1);
        let meddle = add_instant(&mut scenario, P0, "Meddle", MEDDLE);
        let bolt = add_bolt(&mut scenario);
        let mut runner = p1_priority(scenario);
        if at_player {
            runner.cast(bolt).target_player(P0).commit();
        } else {
            runner.cast(bolt).target_object(bears).commit();
        }
        pass_to(&mut runner, P0);
        runner.cast(meddle).target_object(bolt).commit();
        assert_eq!(targets_of(&runner, meddle), [TargetRef::Object(bolt)]);

        if at_player {
            assert_target_unchanged(&mut runner, meddle, bolt, None);
        } else {
            assert_target_becomes(&mut runner, meddle, meddle, bolt, courser);
        }
    }
}

/// CR 608.2d: with two other creatures P0 chooses, and Lightning Bolt gets the one P0 names. Players
/// are legal targets of Lightning Bolt, but they are not creatures.
#[test]
fn the_dragons_controller_chooses_among_several_creatures() {
    let Choice {
        mut runner,
        dragon,
        bolt,
        bears,
        courser,
    } = open_choice();
    assert_eq!(offered(runner.state()), objects([bears, courser]));
    assert_eq!(
        restriction(runner.state()),
        Some(&NewTargetRestriction {
            filter: TargetFilter::Typed(
                TypedFilter::creature().properties(vec![FilterProp::Another])
            ),
            source_id: dragon,
        })
    );
    let proposed: Vec<TargetRef> = candidate_actions(runner.state())
        .into_iter()
        .filter_map(|candidate| match candidate.action {
            GameAction::RetargetSpell { new_targets } => Some(new_targets),
            _ => None,
        })
        .flatten()
        .flatten()
        .collect();
    assert_eq!(sorted(proposed), objects([bears, courser]), "the AI's");

    let WaitingFor::RetargetChoice { slot_pools, .. } = &runner.state().waiting_for else {
        unreachable!("the choice is open");
    };
    let second = slot_pools[0][1].clone();
    let answered = runner.act(pick(second.clone())).expect("a legal creature");
    assert_eq!(finished_retargets(&answered.events), [dragon]);
    assert_eq!(targets_of(&runner, bolt), [second]);
}

/// CR 115.7a + CR 608.2d: "another creature" is neither a player nor the Dragon.
#[test]
fn a_player_or_the_dragon_is_refused_as_the_new_target() {
    let Choice {
        mut runner,
        dragon,
        bolt,
        courser,
        ..
    } = open_choice();
    for target in [
        TargetRef::Player(P0),
        TargetRef::Player(P1),
        TargetRef::Object(dragon),
    ] {
        assert_refused(&mut runner, target);
        assert_eq!(targets_of(&runner, bolt), [TargetRef::Object(dragon)]);
    }
    runner
        .act(pick(TargetRef::Object(courser)))
        .expect("another creature");
    assert_eq!(targets_of(&runner, bolt), [TargetRef::Object(courser)]);
}

/// CR 115.7a + CR 115.10a: P1's spell, not P0's ability, has to be able to target the new creature.
/// P1's hexproof Gladecover Scout is offered and P0's isn't.
#[test]
fn the_new_target_has_to_be_legal_for_the_spell() {
    let mut scenario = table(2);
    let dragon = add_dragon(&mut scenario);
    let [own_scout, their_scout] = [P0, P1].map(|player| {
        scenario
            .add_creature(player, "Gladecover Scout", 1, 1)
            .from_oracle_text_with_keywords(&["Hexproof"], GLADECOVER_SCOUT)
            .id()
    });
    let bears = add_bears(&mut scenario, P0);
    let bolt = add_bolt(&mut scenario);
    let mut runner = p1_priority(scenario);
    runner.cast(bolt).target_object(dragon).commit();
    let ability = activate_dragon(&mut runner, dragon, bolt);
    resolve(&mut runner, ability);

    assert_eq!(
        runner.state().objects[&own_scout].zone,
        Zone::Battlefield,
        "P0's Scout is there to be left out"
    );
    assert_eq!(offered(runner.state()), objects([their_scout, bears]));
}

/// CR 115.7a: with no other creature the target can't change. The players, whom Lightning Bolt could
/// target, are not offered.
#[test]
fn a_lone_dragon_stays_the_target() {
    let mut scenario = table(2);
    let dragon = add_dragon(&mut scenario);
    let bolt = add_bolt(&mut scenario);
    let mut runner = p1_priority(scenario);
    runner.cast(bolt).target_object(dragon).commit();
    let ability = activate_dragon(&mut runner, dragon, bolt);

    assert_target_unchanged(&mut runner, ability, bolt, Some(dragon));

    resolve(&mut runner, bolt);
    assert_eq!(damage(&runner, dragon), 3);
}

/// CR 303.4a: an Aura spell's target is defined by its enchant ability, and changes like any other.
#[test]
fn an_aura_spell_is_moved_to_the_other_creature() {
    let mut scenario = table(2);
    let dragon = add_dragon(&mut scenario);
    let bears = add_bears(&mut scenario, P0);
    let pacifism = scenario
        .add_spell_to_hand_from_oracle(P1, "Pacifism", false, PACIFISM)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], PACIFISM)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = p1_priority(scenario);
    runner.cast(pacifism).target_object(dragon).commit();
    let ability = activate_dragon(&mut runner, dragon, pacifism);

    assert_target_becomes(&mut runner, ability, dragon, pacifism, bears);

    resolve(&mut runner, pacifism);
    assert_eq!(
        runner.state().objects[&pacifism].attached_to,
        Some(AttachTarget::Object(bears))
    );
}

/// CR 608.2d: loading a saved game builds the choice again, and it still offers creatures only.
#[test]
fn a_restored_choice_still_offers_only_other_creatures() {
    let Choice {
        runner: saved,
        dragon,
        bolt,
        bears,
        courser,
    } = open_choice();
    assert_eq!(offered(saved.state()), objects([bears, courser]));
    for envelope in [
        PersistedGameState::capture(saved.state().clone()),
        PersistedGameState::Raw(Box::new(saved.state().clone())),
    ] {
        let wire = serde_json::to_value(envelope).expect("save");
        let restored = serde_json::from_value::<PersistedGameState>(wire)
            .expect("load")
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .expect("admit")
            .finalize_after_rehydration(|_| Ok(()))
            .expect("restore");
        let mut runner = GameRunner::from_state(restored);

        assert_eq!(offered(runner.state()), objects([bears, courser]));
        assert_eq!(restriction(runner.state()), restriction(saved.state()));
        for target in [TargetRef::Player(P1), TargetRef::Object(dragon)] {
            assert_refused(&mut runner, target);
        }
        runner
            .act(pick(TargetRef::Object(bears)))
            .expect("another creature");
        assert_eq!(targets_of(&runner, bolt), [TargetRef::Object(bears)]);
    }
}

/// CR 800.4a: P2 concedes while P0 is choosing. P2's creature leaves with P2, and the choice still
/// offers creatures only.
#[test]
fn a_player_leaving_during_the_choice_leaves_the_other_creatures() {
    let mut scenario = table(3);
    let dragon = add_dragon(&mut scenario);
    let bears = add_bears(&mut scenario, P0);
    let courser = add_courser(&mut scenario, P1);
    let mastodon = add_mastodon(&mut scenario, P2);
    let bolt = add_bolt(&mut scenario);
    let mut runner = p1_priority(scenario);
    runner.cast(bolt).target_object(dragon).commit();
    let ability = activate_dragon(&mut runner, dragon, bolt);
    resolve(&mut runner, ability);
    assert_eq!(offered(runner.state()), objects([bears, courser, mastodon]));
    let described = restriction(runner.state()).cloned();
    assert!(described.is_some());

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");

    assert_eq!(offered(runner.state()), objects([bears, courser]));
    assert_eq!(restriction(runner.state()).cloned(), described);
    assert_refused(&mut runner, TargetRef::Player(P1));
    runner
        .act(pick(TargetRef::Object(courser)))
        .expect("another creature");
    assert_eq!(targets_of(&runner, bolt), [TargetRef::Object(courser)]);
}
