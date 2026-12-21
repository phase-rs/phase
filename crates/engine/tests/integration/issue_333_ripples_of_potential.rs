//! CR 701.34a + CR 608.2d: proliferating and choosing which recipients
//! phase out are two independent, untargeted resolution choices.
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::proposed_event::ProposedEvent;

const RIPPLES: &str = "Proliferate, then choose any number of permanents you control that had a counter put on them this way. Those permanents phase out. (To proliferate, choose any number of permanents and/or players, then give each another counter of each kind already there. Treat phased-out permanents and anything attached to them as though they don't exist until their controller's next turn.)";

fn ripples(s: &mut GameScenario) -> ObjectId {
    s.at_phase(Phase::PreCombatMain);
    s.add_spell_to_hand_from_oracle(P0, "Ripples of Potential", true, RIPPLES)
        .id()
}

fn bears_with_counter(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .with_plus_counters(1)
        .id()
}

fn ballista_with_counter(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Walking Ballista", 0, 0,
        "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.")
        .as_artifact_creature()
        .with_plus_counters(1)
        .id()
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
    r.state().objects[&id].counters(Reader::Outside)[&CounterType::Plus1Plus1]
}

#[test]
fn first_proliferate_prompt_replays_with_its_result_set() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let bear = bears_with_counter(&mut s);
    let mut r = s.build();
    let cast = r.cast(spell).commit();
    let mut replay = cast.state().clone();
    cast.resolve();

    let live = r.state();
    assert!(matches!(
        &live.waiting_for,
        WaitingFor::ProliferateChoice { player: P0, eligible }
            if eligible == &[TargetRef::Object(bear)]
    ));
    assert!(live
        .active_proliferate_frame()
        .unwrap()
        .referent_set
        .is_some());
    for command in live
        .resolved_rules_journal
        .entries_since(replay.resolved_rules_journal.entries().len())
        .iter()
        .filter_map(|entry| entry.command.as_ref())
    {
        crate::support::try_apply_resolved_command(&mut replay, command)
            .unwrap_or_else(|error| panic!("{command:?} refused: {error}"));
    }
    assert_eq!(replay.waiting_for, live.waiting_for);
    assert_eq!(replay.resolution_stack, live.resolution_stack);
}

#[test]
fn restored_proliferate_choice_excludes_phased_out_permanents() {
    use engine::types::game_state::PersistedGameState;
    use engine::types::zones::Zone;

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bear = s
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .id();
    let recipient = ballista_with_counter(&mut s);
    let draw = s
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .id();
    let slip = s.add_spell_to_hand_from_oracle(P0, "Slip Out the Back", true,
        "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)").id();
    let plan = s.add_spell_to_hand_from_oracle(P0, "Contentious Plan", false,
        "Proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)\nDraw a card.").id();
    let mut r = s.build();
    r.cast(slip).target_object(bear).resolve();
    assert!(r.state().objects[&bear].is_phased_out());
    assert_eq!(plus(&r, bear), 1);
    r.cast(plan).resolve();
    let expected = WaitingFor::ProliferateChoice {
        player: P0,
        eligible: vec![TargetRef::Object(recipient)],
    };
    assert_eq!(r.state().waiting_for, expected);
    assert_eq!(r.state().objects[&draw].zone, Zone::Library);

    // The v0.145.0 writer also offered the phased-out Bears.
    let mut saved =
        serde_json::to_value(PersistedGameState::Raw(Box::new(r.state().clone()))).unwrap();
    saved["waiting_for"]["data"]["eligible"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::to_value(TargetRef::Object(bear)).unwrap());
    let restored = serde_json::from_value::<PersistedGameState>(saved)
        .unwrap()
        .into_game_state()
        .unwrap();
    let mut r = GameRunner::from_state(restored);
    assert_eq!(r.state().waiting_for, expected);
    assert!(r.act(select(&[bear])).is_err());
    assert_eq!(r.state().waiting_for, expected);
    assert_eq!(plus(&r, bear), 1);
    proliferate(&mut r, &[recipient]);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(r.state().stack.is_empty() && r.state().resolution_stack.is_empty());
    assert_eq!(r.state().objects[&draw].zone, Zone::Hand);
    assert!(r.state().objects[&bear].is_phased_out());
    assert_eq!([plus(&r, bear), plus(&r, recipient)], [1, 2]);
}

#[test]
fn rebased_proliferate_frame_owns_the_recast_spells_result_set() {
    use engine::analysis::repetition_delta::grouped_rebase_for_tests;
    use engine::types::game_state::PendingCounterPostAction;
    use engine::types::zones::Zone;

    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let ballista = ballista_with_counter(&mut s);
    let season = doubling_season(&mut s);
    s.add_enchantment_from_oracle(P0, "Hardened Scales", "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.");
    let regrowth = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Regrowth",
            false,
            "Return target card from your graveyard to your hand.",
        )
        .id();
    let mut r = s.build();
    let before_first = r.state().clone();
    let cast = r.cast(spell).commit();
    let committed_first = cast.state().clone();
    cast.resolve();
    let first_prompt = r.state().clone();
    let first = first_prompt
        .active_proliferate_frame()
        .unwrap()
        .referent_set
        .unwrap();
    proliferate(&mut r, &[ballista]);
    let first_replacement = r.state().clone();
    assert!(first_replacement.active_counter_additions().is_some());
    choose_counter_replacement(&mut r, ballista, season);
    pool(&r, &[ballista]);
    finish(&mut r, &[], &[ballista]);
    assert_eq!(plus(&r, ballista), 4);

    r.cast(regrowth)
        .target_object(spell)
        .resolve()
        .assert_zone(&[spell], Zone::Hand);
    let before_second = r.state().clone();
    let cast = r.cast(spell).commit();
    let committed_second = cast.state().clone();
    cast.resolve();
    let live = r.state();
    let second = live
        .active_proliferate_frame()
        .unwrap()
        .referent_set
        .unwrap();
    assert_ne!(first, second);
    assert!(!committed_second.tracked_object_sets.contains_key(&second));
    let replay_through = |end| {
        let mut replay = committed_second.clone();
        let advanced = grouped_rebase_for_tests(
            [&before_first, &committed_first, end],
            [&before_second, &replay],
        )
        .expect("rebase the first resolution onto the second cast");
        for command in advanced
            .entries
            .iter()
            .filter_map(|entry| entry.command.as_ref())
        {
            crate::support::try_apply_resolved_command(&mut replay, command)
                .unwrap_or_else(|error| panic!("{command:?} refused: {error}"));
        }
        replay
    };
    let replay = replay_through(&first_prompt);
    assert_eq!(
        replay.tracked_object_sets[&second],
        live.tracked_object_sets[&second]
    );
    assert_eq!(
        replay.active_proliferate_frame().unwrap().referent_set,
        Some(second)
    );
    proliferate(&mut r, &[ballista]);
    let replay = replay_through(&first_replacement);
    assert!(matches!(
        replay.waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    assert_eq!(
        replay.tracked_object_sets[&second],
        r.state().tracked_object_sets[&second]
    );
    let completion = replay
        .active_counter_additions()
        .expect("rebase must park counter additions at the replacement choice")
        .completion
        .as_ref()
        .expect("the queue must retain the proliferate completion");
    let [PendingCounterPostAction::ContinueProliferateActions { pending }] =
        completion.post_actions.as_slice()
    else {
        panic!("expected queued proliferate completion: {completion:?}");
    };
    assert_eq!(pending.referent_set, Some(second));
    choose_counter_replacement(&mut r, ballista, season);
    pool(&r, &[ballista]);
    finish(&mut r, &[ballista], &[]);
    assert_eq!(plus(&r, ballista), 7);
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
    let a = bears_with_counter(&mut s);
    let b = s
        .add_creature(P1, "Deadly Insect", 6, 1)
        .from_oracle_text_with_keywords(
            &["Shroud"],
            "Shroud (This creature can't be the target of spells or abilities.)",
        )
        .controlled_by(P0)
        .with_plus_counters(1)
        .id();
    s.with_counter(b, CounterType::Shield, 1);
    let other = s
        .add_creature_from_oracle(P1, "Walking Corpse", 2, 2, "")
        .with_plus_counters(1)
        .id();
    let earlier = s
        .add_creature_from_oracle(P0, "Savannah Lions", 2, 1, "")
        .id();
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
    assert_eq!(
        r.state().objects[&b].counters(Reader::Outside)[&CounterType::Shield],
        2
    );
    assert_eq!(r.state().players[1].poison_counters, 2);
    pool(&r, &[a, b]);
    for bad in [vec![earlier], vec![other], vec![a, a]] {
        assert!(r.act(select(&bad)).is_err());
        pool(&r, &[a, b]);
    }
    finish(&mut r, &[b], &[a, other, earlier]);
    // CR 702.26d: phasing preserves both kinds of counters.
    assert_eq!(plus(&r, b), 2);
    assert_eq!(
        r.state().objects[&b].counters(Reader::Outside)[&CounterType::Shield],
        2
    );
}

#[test]
fn singleton_can_be_declined_and_empty_proliferation_does_not_reuse_recipients() {
    let mut s = GameScenario::new();
    let first = ripples(&mut s);
    let second = ripples(&mut s);
    let a = bears_with_counter(&mut s);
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
fn no_counters_skips_proliferate_prompt() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let a = s
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .id();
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
    let a = bears_with_counter(&mut s);
    let walker = s
        .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.")
        .id();
    s.add_enchantment_from_oracle(P0, "Solemnity", "Players can't get counters.\nCounters can't be put on artifacts, creatures, enchantments, or lands.");
    let mut r = s.build();
    r.cast(spell).resolve();
    proliferate(&mut r, &[a, walker]);
    assert_eq!(plus(&r, a), 1);
    assert_eq!(
        r.state().objects[&walker].counters(Reader::Outside)[&CounterType::Loyalty],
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

fn doubling_season(s: &mut GameScenario) -> ObjectId {
    s.add_enchantment_from_oracle(P0, "Doubling Season", "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.").id()
}

fn choose_counter_replacement(r: &mut GameRunner, recipient: ObjectId, first: ObjectId) {
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected counter ordering, got {:?}", r.state().waiting_for);
    };
    let proposed = &r.state().pending_replacement.as_ref().unwrap().proposed;
    assert!(matches!(
        proposed,
        ProposedEvent::AddCounter { count: 1, .. }
    ));
    assert_eq!(proposed.affected_object_id(), Some(recipient));
    assert_eq!(candidates.len(), 2);
    let index = candidates
        .iter()
        .position(|c| c.source_id == first)
        .unwrap();
    r.act(GameAction::ChooseReplacement { index }).unwrap();
}

#[test]
fn resumed_placement_uses_the_instructions_set() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let season = doubling_season(&mut s);
    s.add_enchantment_from_oracle(P0, "Hardened Scales", "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.");
    let recipient = bears_with_counter(&mut s);
    let other = s
        .add_creature_from_oracle(P0, "Walking Corpse", 2, 2, "")
        .with_plus_counters(1)
        .id();
    let mut r = s.build();
    r.cast(spell).resolve();
    let owned = r
        .state()
        .active_proliferate_frame()
        .unwrap()
        .referent_set
        .expect("Ripples must retain its instruction's result set");
    assert_eq!(r.state().chain_tracked_set_id, Some(owned));
    proliferate(&mut r, &[recipient]);
    choose_counter_replacement(&mut r, recipient, season);
    assert_eq!(r.state().tracked_object_sets[&owned], [recipient]);
    assert_eq!([plus(&r, recipient), plus(&r, other)], [4, 1]);
    pool(&r, &[recipient]);
    finish(&mut r, &[recipient], &[other]);
}

#[test]
fn resumed_replacement_orders_exclude_zero_counter_placements() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    let season = doubling_season(&mut s);
    let vorinclex = s.add_creature_from_oracle(P1, "Vorinclex, Monstrous Raider", 6, 6,
        "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.").id();
    let [halved, doubled] = [(); 2].map(|()| ballista_with_counter(&mut s));
    let mut r = s.build();
    r.cast(spell).resolve();
    assert_eq!([plus(&r, halved), plus(&r, doubled)], [1, 1]);
    proliferate(&mut r, &[halved, doubled]);
    // CR 616.1e + CR 614.6: halving first rounds down to zero. Doubling
    // first leaves one counter after Vorinclex applies.
    choose_counter_replacement(&mut r, halved, vorinclex);
    assert_eq!([plus(&r, halved), plus(&r, doubled)], [1, 1]);
    choose_counter_replacement(&mut r, doubled, season);
    assert_eq!([plus(&r, halved), plus(&r, doubled)], [1, 2]);
    pool(&r, &[doubled]);
    assert!(r.act(select(&[halved])).is_err());
    pool(&r, &[doubled]);
    finish(&mut r, &[doubled], &[halved]);
}

#[test]
fn replacement_pause_and_repeated_actions_union_only_committed_objects() {
    let mut s = GameScenario::new();
    let spell = ripples(&mut s);
    s.add_creature_from_oracle(P0, "Tekuthal, Inquiry Dominus", 3, 5, "Flying\nIf you would proliferate, proliferate twice instead.\n{1}{U/P}{U/P}, Remove three counters from among other artifacts, creatures, and planeswalkers you control: Put an indestructible counter on Tekuthal. ({U/P} can be paid with either {U} or 2 life.)");
    doubling_season(&mut s);
    s.add_enchantment_from_oracle(P0, "Hardened Scales", "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.");
    let middle = bears_with_counter(&mut s);
    let charge = CounterType::Generic("charge".into());
    let [before, after, second] = [(); 3].map(|()| {
        let id = s
            .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
            .id();
        s.with_counter(id, charge.clone(), 1);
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
    assert_eq!(
        r.state().objects[&before].counters(Reader::Outside)[&charge],
        3
    );
    assert_eq!(plus(&r, middle), 1);
    assert_eq!(
        r.state().objects[&after].counters(Reader::Outside)[&charge],
        1
    );
    events.extend(
        r.act(GameAction::ChooseReplacement { index: 0 })
            .unwrap()
            .events,
    );
    assert!(matches!(plus(&r, middle), 4 | 5));
    assert_eq!(
        r.state().objects[&after].counters(Reader::Outside)[&charge],
        3
    );
    events.extend(proliferate(&mut r, &[second]));
    assert_eq!(
        r.state().objects[&after].counters(Reader::Outside)[&charge],
        3
    );
    assert_eq!(
        r.state().objects[&second].counters(Reader::Outside)[&charge],
        3
    );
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
