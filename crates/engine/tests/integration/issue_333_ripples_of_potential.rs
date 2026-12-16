//! CR 701.34a + CR 608.2d: proliferating and choosing which recipients
//! phase out are two independent, untargeted resolution choices.
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, DrawReplacementScope, Effect, EffectKind, QuantityExpr,
    ReplacementDefinition, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::proposed_event::ProposedEvent;
use engine::types::replacements::ReplacementEvent;

const RIPPLES: &str = "Proliferate, then choose any number of permanents you control that had a counter put on them this way. Those permanents phase out. (To proliferate, choose any number of permanents and/or players, then give each another counter of each kind already there. Treat phased-out permanents and anything attached to them as though they don't exist until their controller's next turn.)";

fn ripples(s: &mut GameScenario) -> ObjectId {
    s.at_phase(Phase::PreCombatMain);
    s.add_spell_to_hand_from_oracle(P0, "Ripples of Potential", true, RIPPLES)
        .id()
}

fn carrier(s: &mut GameScenario, name: &str) -> ObjectId {
    s.add_creature(P0, name, 2, 2).with_plus_counters(1).id()
}

fn select(ids: &[ObjectId]) -> GameAction {
    GameAction::SelectTargets {
        targets: ids.iter().copied().map(TargetRef::Object).collect(),
    }
}

fn proliferate(r: &mut GameRunner, ids: &[ObjectId]) -> Vec<GameEvent> {
    let WaitingFor::ProliferateChoice {
        player: P0,
        eligible,
    } = &r.state().waiting_for
    else {
        panic!("expected proliferate, got {:?}", r.state().waiting_for)
    };
    assert!(ids
        .iter()
        .all(|id| eligible.contains(&TargetRef::Object(*id))));
    r.act(select(ids)).unwrap().events
}

fn pool(r: &GameRunner, ids: &[ObjectId]) {
    let WaitingFor::ChooseObjectsSelection {
        player: P0,
        eligible,
        min: 0,
        max,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected subset choice, got {:?}", r.state().waiting_for)
    };
    assert_eq!(*max, Some(ids.len() as u32));
    assert_eq!(eligible.len(), ids.len(), "{eligible:?}");
    for id in ids {
        assert!(eligible.contains(&TargetRef::Object(*id)), "{eligible:?}");
    }
}

fn finish(r: &mut GameRunner, chosen: &[ObjectId], unchanged: &[ObjectId]) {
    r.act(select(chosen)).unwrap();
    let state = r.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    for id in chosen {
        assert!(state.objects[id].is_phased_out(), "{id:?}");
    }
    for id in unchanged {
        assert!(state.objects[id].is_phased_in(), "{id:?}");
    }
}

fn plus(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id].counters[&CounterType::Plus1Plus1]
}

#[test]
fn strict_subset_excludes_other_controllers_players_and_earlier_placements() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let growth = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Battlegrowth",
            true,
            "Put a +1/+1 counter on target creature.",
        )
        .id();
    let a = carrier(&mut s, "A");
    let b = s
        .add_creature(P1, "Borrowed", 2, 2)
        .controlled_by(P0)
        .with_keyword(Keyword::Shroud)
        .with_plus_counters(1)
        .id();
    s.with_counter(b, CounterType::Time, 1);
    let other = s
        .add_creature(P1, "Opponent", 2, 2)
        .with_plus_counters(1)
        .id();
    let earlier = s.add_creature(P0, "Earlier", 2, 2).id();
    let mut r = s.build();
    r.state_mut().players[1].poison_counters = 1;
    r.cast(growth).target_object(earlier).resolve();
    assert_eq!(plus(&r, earlier), 1);
    assert!(r.state().stack.is_empty());
    let cast = r.cast(spell).commit();
    let StackEntryKind::Spell {
        ability: Some(root),
        ..
    } = &cast.state().stack.last().unwrap().kind
    else {
        panic!("expected a spell on the stack");
    };
    assert!(
        std::iter::successors(Some(root.as_ref()), |node| node.sub_ability.as_deref())
            .all(|node| node.targets.is_empty())
    );
    cast.resolve();
    let targets = vec![
        TargetRef::Object(a),
        TargetRef::Object(b),
        TargetRef::Object(other),
        TargetRef::Player(P1),
    ];
    let WaitingFor::ProliferateChoice {
        player: P0,
        eligible,
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert!(eligible.contains(&TargetRef::Object(earlier)));
    assert!(targets.iter().all(|id| eligible.contains(id)));
    r.act(GameAction::SelectTargets { targets }).unwrap();
    for id in [a, b, other] {
        assert_eq!(plus(&r, id), 2);
    }
    assert_eq!(plus(&r, earlier), 1);
    assert_eq!(r.state().objects[&b].counters[&CounterType::Time], 2);
    assert_eq!(r.state().players[1].poison_counters, 2);
    pool(&r, &[a, b]);
    for bad in [vec![earlier], vec![other], vec![a, a]] {
        assert!(r.act(select(&bad)).is_err());
        pool(&r, &[a, b]);
    }
    finish(&mut r, &[b], &[a, other, earlier]);
    // CR 702.26d: phasing preserves both kinds of counters.
    assert_eq!(plus(&r, b), 2);
    assert_eq!(r.state().objects[&b].counters[&CounterType::Time], 2);
}

#[test]
fn singleton_can_be_declined_and_empty_proliferation_does_not_reuse_recipients() {
    let mut s = GameScenario::new();
    let first = ripples(&mut s);
    let second = ripples(&mut s);
    let a = carrier(&mut s, "A");
    let mut r = s.build();
    r.cast(first).resolve();
    proliferate(&mut r, &[a]);
    assert_eq!(plus(&r, a), 2);
    pool(&r, &[a]);
    finish(&mut r, &[], &[a]);
    r.cast(second).resolve();
    let events = proliferate(&mut r, &[]);
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::PlayerPerformedAction {
            action: PlayerActionKind::Proliferate,
            ..
        }
    )));
    assert_eq!(plus(&r, a), 2);
    pool(&r, &[]);
    finish(&mut r, &[], &[a]);
}

#[test]
fn declined_proliferation_starts_a_distinct_set_inside_an_active_chain() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let earlier = carrier(&mut s, "Earlier");
    let mut r = s.build();
    let state = r.state_mut();
    let root = engine::game::ability_utils::build_resolved_from_def(
        &state.objects[&spell].abilities[0],
        spell,
        P0,
    );
    let prior = TrackedSetId(state.next_tracked_set_id);
    state.next_tracked_set_id += 1;
    state.tracked_object_sets.insert(prior, vec![earlier]);
    state.chain_tracked_set_id = Some(prior);

    // Depth zero would clear the prior publication before Ripples runs.
    engine::game::effects::resolve_ability_chain(state, &root, &mut Vec::new(), 1).unwrap();
    let recipients = state.chain_tracked_set_id.unwrap();
    proliferate(&mut r, &[]);
    assert_ne!(recipients, prior);
    assert!(r.state().tracked_object_sets[&recipients].is_empty());
    assert_eq!(r.state().tracked_object_sets[&prior], [earlier]);
    pool(&r, &[]);
    finish(&mut r, &[], &[earlier]);
}

fn proliferate_modifiers(s: &mut GameScenario) -> (ObjectId, ObjectId) {
    let text = "If you would proliferate, proliferate twice instead.";
    let tekuthal = s
        .add_creature_from_oracle(P0, "Tekuthal, Inquiry Dominus", 3, 3, text)
        .id();
    // Two printed doublers commute. Pair Tekuthal with a synthetic fixed
    // count so the replacement pipeline must ask which applies first.
    let mut fixed = parse_oracle_text(text, "Fixed", &[], &[], &[])
        .replacements
        .pop()
        .unwrap();
    fixed.execute.as_mut().unwrap().repeat_for = Some(QuantityExpr::Fixed { value: 2 });
    let setter = s
        .add_creature(P0, "Fixed", 2, 2)
        .with_replacement_definition(fixed)
        .id();
    (tekuthal, setter)
}

fn order_proliferate(r: &mut GameRunner, (tekuthal, setter): (ObjectId, ObjectId)) {
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected proliferate ordering, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|c| c.source_id == tekuthal));
    let index = candidates
        .iter()
        .position(|c| c.source_id == setter)
        .unwrap();
    r.act(GameAction::ChooseReplacement { index }).unwrap();
}

#[test]
fn proliferate_event_ordering_preserves_the_source_of_committed_receipts() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let modifiers = proliferate_modifiers(&mut s);
    let a = carrier(&mut s, "First");
    let b = carrier(&mut s, "Last");
    let skipped = carrier(&mut s, "Skipped");
    let mut r = s.build();
    r.cast(spell).resolve();
    order_proliferate(&mut r, modifiers);
    proliferate(&mut r, &[a]);
    proliferate(&mut r, &[]);
    proliferate(&mut r, &[]);
    proliferate(&mut r, &[b]);
    assert_eq!([plus(&r, a), plus(&r, b), plus(&r, skipped)], [2, 2, 1]);
    pool(&r, &[a, b]);
    finish(&mut r, &[b], &[a, skipped]);
}

#[test]
fn terminal_replacement_proliferate_keeps_its_source_inside_another_spell() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Island", "Forest"]);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Serum Visions", false, "Draw a card. Scry 2.")
        .id();
    // A synthetic substitute makes the terminal proliferate independent of
    // the spell whose scry is still waiting for the draw to finish.
    let substitute = ReplacementDefinition::new(ReplacementEvent::Draw)
        .draw_scope(DrawReplacementScope::IndividualDraw)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Proliferate,
        ));
    let source = s
        .add_creature(P0, "Draw substitute", 2, 2)
        .with_replacement_definition(substitute)
        .id();
    let modifiers = proliferate_modifiers(&mut s);
    let recipient = carrier(&mut s, "Recipient");
    let mut r = s.build();
    r.cast(spell).resolve();
    assert_eq!(
        r.state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.source_id),
        Some(spell),
        "expected the outer spell to be resolving, got {:?}",
        r.state().waiting_for
    );
    let Some(pending) = &r.state().pending_replacement else {
        panic!(
            "expected a pending replacement, got {:?}",
            r.state().waiting_for
        );
    };
    let ProposedEvent::Proliferate { source_id, .. } = &pending.proposed else {
        panic!(
            "expected a proposed proliferate, got {:?}",
            pending.proposed
        );
    };
    assert_eq!(*source_id, source);
    order_proliferate(&mut r, modifiers);
    assert_eq!(
        r.state().active_proliferate_frame().unwrap().source_id,
        source
    );
    proliferate(&mut r, &[recipient]);
    proliferate(&mut r, &[]);
    proliferate(&mut r, &[]);
    let events = proliferate(&mut r, &[]);
    assert!(events
        .iter()
        .any(|event| matches!(event, GameEvent::EffectResolved {
        kind: EffectKind::Proliferate, source_id, ..
    } if *source_id == source)));
    assert_eq!(plus(&r, recipient), 2);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::ScryChoice { player: P0, cards } if cards.len() == 2)
    );
}

#[test]
fn no_counters_skips_proliferate_prompt() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let a = s.add_creature(P0, "No counters", 2, 2).id();
    let mut r = s.build();
    r.cast(spell).resolve();
    pool(&r, &[]);
    finish(&mut r, &[], &[a]);
}

#[test]
fn solemnity_excludes_prevented_placements() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let second = ripples(&mut s);
    let a = carrier(&mut s, "A");
    let walker = s
        .add_creature(P0, "Walker", 0, 0)
        .as_planeswalker_with_loyalty("Jace", 3)
        .id();
    s.add_enchantment_from_oracle(P0, "Solemnity", "Players can't get counters.\nCounters can't be put on artifacts, creatures, enchantments, or lands.");
    let mut r = s.build();
    r.cast(spell).resolve();
    proliferate(&mut r, &[a, walker]);
    assert_eq!(plus(&r, a), 1);
    assert_eq!(
        r.state().objects[&walker].counters[&CounterType::Loyalty],
        4
    );
    pool(&r, &[walker]);
    finish(&mut r, &[walker], &[a]);

    r.cast(second).resolve();
    let WaitingFor::ProliferateChoice {
        player: P0,
        eligible,
    } = &r.state().waiting_for
    else {
        panic!("expected a second proliferate choice");
    };
    assert_eq!(eligible, &[TargetRef::Object(a)]);
    proliferate(&mut r, &[a]);
    assert_eq!(plus(&r, a), 1);
    pool(&r, &[]);
    finish(&mut r, &[], &[a]);
}

#[test]
fn replacement_pause_and_repeated_actions_union_only_committed_objects() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    s.add_creature_from_oracle(P0, "Tekuthal, Inquiry Dominus", 3, 3, "Flying\nIf you would proliferate, proliferate twice instead.\n{1}{U/P}{U/P}, Remove three counters from among other artifacts, creatures, and planeswalkers you control: Put an indestructible counter on Tekuthal. ({U/P} can be paid with either {U} or 2 life.)");
    s.add_enchantment_from_oracle(P0, "Doubling Season", "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.");
    s.add_enchantment_from_oracle(P0, "Hardened Scales", "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.");
    let middle = carrier(&mut s, "Middle");
    let [before, after, second] = ["Before", "After", "Second"].map(|name| {
        let id = s.add_artifact_from_oracle(P0, name, "").id();
        s.with_counter(id, CounterType::Time, 1);
        id
    });
    let mut r = s.build();
    r.cast(spell).resolve();
    let mut events = proliferate(&mut r, &[before, middle, after]);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(r.state().objects[&before].counters[&CounterType::Time], 3);
    assert_eq!(plus(&r, middle), 1);
    assert_eq!(r.state().objects[&after].counters[&CounterType::Time], 1);
    events.extend(
        r.act(GameAction::ChooseReplacement { index: 0 })
            .unwrap()
            .events,
    );
    assert!(matches!(plus(&r, middle), 4 | 5));
    assert_eq!(r.state().objects[&after].counters[&CounterType::Time], 3);
    events.extend(proliferate(&mut r, &[second]));
    assert_eq!(r.state().objects[&after].counters[&CounterType::Time], 3);
    assert_eq!(r.state().objects[&second].counters[&CounterType::Time], 3);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::Proliferate,
                    ..
                }
            ))
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::Proliferate,
                    ..
                }
            ))
            .count(),
        1
    );
    let all = [before, middle, after, second];
    pool(&r, &all);
    finish(&mut r, &all, &[]);
}
