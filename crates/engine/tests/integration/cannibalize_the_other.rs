//! Cannibalize: "Choose two target creatures controlled by the same player.
//! Exile one of those creatures and put two +1/+1 counters on the other."
//! CR 608.2c + CR 608.2d: the controller picks which announced target is
//! exiled; "the other" is the unpicked target, which stays on the battlefield
//! and receives the counters (CR 400.7: the exiled object is a new object).
use engine::game::object_reads::Reader;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, TargetFilter, ZoneChoiceCandidateSource};
use engine::types::zones::Zone;

#[test]
fn cannibalize_other_target_gets_the_counters() {
    let parsed = parse_oracle_text(
        "Choose two target creatures controlled by the same player. Exile one of those creatures and put two +1/+1 counters on the other.",
        "Cannibalize",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    let head = &parsed.abilities[0];
    assert!(matches!(&*head.effect, Effect::TargetOnly { .. }));
    let choose = head.sub_ability.as_deref().expect("pick step");
    assert!(
        matches!(
            &*choose.effect,
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Battlefield,
                candidate_source: ZoneChoiceCandidateSource::ParentTargets,
                ..
            }
        ),
        "got {:?}",
        choose.effect
    );
    let exile = choose.sub_ability.as_deref().expect("exile step");
    assert!(
        matches!(
            &*exile.effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                ..
            }
        ),
        "got {:?}",
        exile.effect
    );
    let counters = exile.sub_ability.as_deref().expect("counter step");
    assert!(
        matches!(
            &*counters.effect,
            Effect::PutCounter {
                target: TargetFilter::ParentTarget,
                ..
            }
        ),
        "the other must be the unexiled target, got {:?}",
        counters.effect
    );
}

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const CANNIBALIZE_ORACLE: &str = "Choose two target creatures controlled by the same player. Exile one of those creatures and put two +1/+1 counters on the other.";
const RAY_OF_COMMAND_ORACLE: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const REDIRECT_ORACLE: &str = "You may choose new targets for target spell.";

fn p1p1(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn add_cannibalize(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Cannibalize", false, CANNIBALIZE_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// Pass priority until the stack is empty, failing on any prompt: the witness
/// is that resolution asks nobody anything.
fn resolve_stack_without_prompts(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("resolution must not prompt, got {other:?}"),
        }
    }
    panic!("stack did not empty");
}

/// Resolve Cannibalize through the production cast pipeline on a board with a
/// third creature, exiling `exile_first` (true: the first target; false: the
/// second).
fn resolve_cannibalize_with(
    exile_first: bool,
    pair_controller: PlayerId,
    setup: impl FnOnce(&mut GameScenario) -> (ObjectId, ObjectId),
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (a, b) = setup(&mut scenario);
    // A third creature controlled by the pair's controller: a legal target for
    // the spell, but never a candidate for the pick.
    let bystander = scenario
        .add_creature(pair_controller, "Bystander", 2, 2)
        .id();
    let spell = add_cannibalize(&mut scenario);
    let mut runner = scenario.build();
    let (exiled, kept) = if exile_first { (a, b) } else { (b, a) };
    runner.cast(spell).target_objects(&[a, b]).resolve();

    // CR 608.2d: P0, the caster, picks exactly one of the two announced
    // targets — never the third creature.
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            up_to,
            ..
        } => {
            assert_eq!(*player, P0, "prompt must go to the caster, not P1");
            let mut offered = cards.clone();
            offered.sort();
            let mut announced = vec![a, b];
            announced.sort();
            assert_eq!(offered, announced, "candidates are the announced pair");
            assert_eq!(*count, 1, "exactly one is exiled");
            assert!(!*up_to, "the pick is mandatory");
        }
        other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
    }
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![bystander],
            })
            .is_err(),
        "an unannounced creature is not a candidate"
    );
    assert!(
        runner
            .act(GameAction::SelectCards { cards: vec![a, b] })
            .is_err(),
        "only one creature is exiled"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![exiled],
        })
        .expect("pick which target is exiled");

    let state = runner.state();
    assert_eq!(state.objects[&exiled].zone, Zone::Exile, "pick is exiled");
    assert_eq!(state.objects[&kept].zone, Zone::Battlefield, "other stays");
    assert_eq!(p1p1(&runner, kept), 2, "the other gets the counters");
    assert_eq!(p1p1(&runner, bystander), 0, "the bystander is untouched");
    // CR 608.2n: resolution completes — priority resumes and the sorcery is
    // in its owner's graveyard.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority resumes, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "nothing left on the stack");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().players[P0.0 as usize]
        .graveyard
        .contains(&spell));
}

#[test]
fn cannibalize_exiles_pick_and_counters_the_other() {
    for exile_first in [true, false] {
        resolve_cannibalize_with(exile_first, P1, |scenario| {
            let a = scenario.add_creature(P1, "Bear A", 2, 2).id();
            let b = scenario.add_creature(P1, "Bear B", 2, 2).id();
            (a, b)
        });
    }
}

/// Different OWNERS but the same controller satisfies the restriction, and the
/// full exile + counters resolution still works.
#[test]
fn cannibalize_accepts_same_controller_with_different_owners() {
    resolve_cannibalize_with(true, P0, |scenario| {
        let a = scenario
            .add_creature(P1, "Bear A", 2, 2)
            .controlled_by(P0)
            .id();
        let b = scenario.add_creature(P0, "Bear B", 2, 2).id();
        (a, b)
    });
}

/// CR 115.1 + CR 601.2c: "controlled by the same player" reads CONTROLLERS.
/// On a board that has a legal same-controller pair, the target prompt rejects
/// a pair split across controllers (same owner, different controller) and then
/// accepts the legal pair — through both public submissions.
#[test]
fn cannibalize_target_prompt_rejects_mixed_controllers_and_accepts_same() {
    for whole_set in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let a = scenario.add_creature(P1, "Bear A", 2, 2).id();
        let b = scenario.add_creature(P1, "Bear B", 2, 2).id();
        // Owned by P1 like A, but controlled by P0.
        let stolen = scenario
            .add_creature(P1, "Stolen Bear", 2, 2)
            .controlled_by(P0)
            .id();
        let spell = add_cannibalize(&mut scenario);
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            })
            .expect("cast Cannibalize");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "a legal pair exists, so the target prompt opens; got {:?}",
            runner.state().waiting_for
        );
        if whole_set {
            assert!(
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(a), TargetRef::Object(stolen)],
                    })
                    .is_err(),
                "a mixed-controller pair is rejected"
            );
            runner
                .act(GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(a), TargetRef::Object(b)],
                })
                .expect("the same-controller pair is accepted");
        } else {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(a)),
                })
                .expect("first target");
            assert!(
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(stolen)),
                    })
                    .is_err(),
                "a second target under another controller is rejected"
            );
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(b)),
                })
                .expect("a second target under the same controller is accepted");
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "Cannibalize is on the stack, got {:?}",
            runner.state().waiting_for
        );
        let entry = runner.state().stack.last().expect("Cannibalize on stack");
        let targets = entry.ability().expect("spell ability").targets.clone();
        assert_eq!(
            targets,
            vec![TargetRef::Object(a), TargetRef::Object(b)],
            "the legal pair is announced"
        );
    }
}

/// CR 608.2b: the same-controller restriction is part of the targets'
/// legality on resolution. A control change that splits the pair makes both
/// targets illegal, so Cannibalize doesn't resolve: no choice, no exile, no
/// counters, and it goes to its owner's graveyard.
#[test]
fn cannibalize_fizzles_when_its_targets_come_under_different_controllers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P1, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P1, "Bear B", 2, 2).id();
    let spell = add_cannibalize(&mut scenario);
    let ray = scenario
        .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[a, b]).commit();
    // P0 holds priority and takes Bear A before Cannibalize resolves.
    runner.cast(ray).target_objects(&[a]).commit();
    resolve_stack_without_prompts(&mut runner);

    let state = runner.state();
    assert_eq!(state.objects[&a].controller, P0, "Ray of Command resolved");
    assert_eq!(state.objects[&b].controller, P1);
    for id in [a, b] {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield, "nothing exiled");
        assert_eq!(p1p1(&runner, id), 0, "no counters");
    }
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.players[P0.0 as usize].graveyard.contains(&spell));
}

const UNSUMMON_ORACLE: &str = "Return target creature to its owner's hand.";

/// Cannibalize targets P0's Grizzly Bears and Bear Cub. When `steal_first`, P1
/// resolves Ray of Command on the Bears; then P0 resolves Unsummon on the
/// Bears. Returns the runner with only Cannibalize left on the stack.
fn cannibalize_after_bears_leave(steal_first: bool) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let cub = scenario.add_creature(P0, "Bear Cub", 2, 2).id();
    let spell = add_cannibalize(&mut scenario);
    let ray = scenario
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY_OF_COMMAND_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[bears, cub]).commit();
    if steal_first {
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes to P1's response");
        runner.cast(ray).target_objects(&[bears]).commit();
        runner.resolve_top();
        assert_eq!(
            runner.state().objects[&bears].controller,
            P1,
            "P1 took the Bears"
        );
        assert_eq!(runner.state().stack.len(), 1, "only Cannibalize remains");
    }
    runner.cast(unsummon).target_objects(&[bears]).commit();
    runner.resolve_top();
    // Ray of Command's "when you lose control" trigger may follow the bounce.
    while runner.state().stack.len() > 1 {
        runner.resolve_top();
    }
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    assert_eq!(
        runner.state().stack.last().map(|entry| entry.id),
        Some(spell),
        "only Cannibalize remains"
    );
    (runner, spell, bears, cub)
}

/// CR 608.2b + CR 608.2h: a target that has left is compared as it last
/// existed. The Bears last existed under P1's control and Bear Cub is P0's, so
/// the pair fails "controlled by the same player": Cannibalize goes to the
/// graveyard without a choice, exile, or counters.
#[test]
fn cannibalize_fizzles_when_a_departed_target_last_had_another_controller() {
    let (mut runner, spell, _bears, cub) = cannibalize_after_bears_leave(true);
    resolve_stack_without_prompts(&mut runner);
    let state = runner.state();
    assert_eq!(
        state.objects[&cub].zone,
        Zone::Battlefield,
        "nothing exiled"
    );
    assert_eq!(p1p1(&runner, cub), 0, "no counters");
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.players[P0.0 as usize].graveyard.contains(&spell));
}

/// Control case: the Bears last existed under P0's control, like Bear Cub, so
/// the group restriction holds and Bear Cub, the sole legal target, is the one
/// exiled.
#[test]
fn cannibalize_exiles_the_sole_legal_target_when_the_departed_one_matched() {
    let (mut runner, spell, bears, cub) = cannibalize_after_bears_leave(false);
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                assert_eq!(*player, P0);
                assert_eq!(cards, &vec![cub], "only the legal target is offered");
                runner
                    .act(GameAction::SelectCards { cards: vec![cub] })
                    .expect("exile Bear Cub");
            }
            _ => break,
        }
    }
    let state = runner.state();
    assert_eq!(
        state.objects[&cub].zone,
        Zone::Exile,
        "the sole legal target is exiled"
    );
    assert_eq!(state.objects[&bears].zone, Zone::Hand);
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
}

/// Same board without the control change: the group restriction still holds,
/// so the pair stays legal and Cannibalize asks for its choice.
#[test]
fn cannibalize_resolves_when_its_targets_keep_one_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P1, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P1, "Bear B", 2, 2).id();
    let spell = add_cannibalize(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[a, b]).resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

/// CR 115.7a + CR 115.7d + CR 115.7e + CR 601.2c: Redirect's new targets must
/// leave Cannibalize's FINAL pair controlled by one player. Through the real
/// Redirect prompt: replacing Bear B with a creature P0 controls is rejected;
/// replacing it with P1's third creature is accepted, and Cannibalize then
/// resolves on the new pair.
#[test]
fn redirect_keeps_cannibalizes_pair_under_one_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P1, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P1, "Bear B", 2, 2).id();
    let c = scenario.add_creature(P1, "Bear C", 2, 2).id();
    let p0_bear = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let spell = add_cannibalize(&mut scenario);
    let redirect = scenario
        .add_spell_to_hand_from_oracle(P1, "Redirect", true, REDIRECT_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[a, b]).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1's response");
    runner.cast(redirect).target_objects(&[spell]).commit();
    for _ in 0..12 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Redirect's option");
            }
            WaitingFor::RetargetChoice { .. } => break,
            ref other => panic!("unexpected Redirect wait state: {other:?}"),
        }
    }
    let WaitingFor::RetargetChoice {
        player,
        current_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Redirect must present the retarget choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(
        current_targets,
        &vec![TargetRef::Object(a), TargetRef::Object(b)]
    );

    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![None, Some(TargetRef::Object(p0_bear))],
            })
            .is_err(),
        "a final pair under two controllers is rejected"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::RetargetChoice { .. }
        ),
        "the rejected submission leaves the prompt open"
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, Some(TargetRef::Object(c))],
        })
        .expect("a same-controller replacement is accepted");

    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == spell)
        .expect("Cannibalize still on the stack");
    assert_eq!(
        entry.ability().expect("spell ability").targets,
        vec![TargetRef::Object(a), TargetRef::Object(c)]
    );

    for _ in 0..8 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::ChooseFromZoneChoice { .. } => break,
            ref other => panic!("unexpected wait state: {other:?}"),
        }
    }
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("Cannibalize asks for its pick");
    };
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = vec![a, c];
    expected.sort();
    assert_eq!(offered, expected, "the retargeted pair is offered");
    runner
        .act(GameAction::SelectCards { cards: vec![a] })
        .expect("exile Bear A");
    assert_eq!(runner.state().objects[&a].zone, Zone::Exile);
    assert_eq!(
        p1p1(&runner, c),
        2,
        "the new other target gets the counters"
    );
    assert_eq!(p1p1(&runner, b), 0, "the replaced target is untouched");
}
