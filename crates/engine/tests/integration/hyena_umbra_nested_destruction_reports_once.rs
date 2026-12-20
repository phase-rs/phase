//! CR 702.89a + CR 701.8a + CR 400.6: armor replaces its host's destruction;
//! the Aura consults its own replacements and reports one actual destruction.
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AttachmentReferent, ContinuousModification, ControllerRef, FilterProp, StaticDefinition,
    TargetFilter, TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{PersistedGameState, ReplacementBoundary, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const HYENA_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";
const LEYLINE_OF_THE_VOID: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.";
const REKNIT: &str = "Regenerate target permanent.";
const FETTERS: &str = "Enchant permanent\nWhen this Aura enters, you gain 4 life.\nEnchanted permanent can't attack or block, and its activated abilities can't be activated unless they're mana abilities.";
const FACTORY: &str = "{T}: Add {C}.\n{1}: This land becomes a 2/2 Assembly-Worker artifact creature until end of turn. It's still a land.\n{T}: Target Assembly-Worker creature gets +1/+1 until end of turn.";
// Typed infrastructure for the complete printed static, not a parser-support claim.
const MYSTIC: &str = "Auras attached to permanents you control have umbra armor. (If an enchanted permanent you control would be destroyed, instead remove all damage from it and destroy an Aura attached to it.)";

fn destroyed_reports(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == id))
        .count()
}
fn regenerated_reports(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, GameEvent::Regenerated { object_id } if *object_id == id))
        .count()
}
fn restore(runner: &mut GameRunner) {
    runner
        .state()
        .resolution_stack
        .validate_at_rest(&runner.state().waiting_for)
        .unwrap();
    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    *runner.state_mut() = serde_json::from_value::<PersistedGameState>(wire)
        .unwrap()
        .into_game_state()
        .unwrap();
}
fn finish(runner: &mut GameRunner, mut events: Vec<GameEvent>) -> Vec<GameEvent> {
    for _ in 0..64 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::ReplacementDecisionOrder { objects, .. } => GameAction::SelectCards {
                cards: vec![objects[0]],
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert!(runner.state().resolution_stack.is_empty());
                return events;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        events.extend(runner.act(action).unwrap().events);
    }
    panic!("destruction did not settle");
}
struct PlanarCleansingBoard {
    runner: GameRunner,
    host: ObjectId,
    umbra: ObjectId,
    cleansing: ObjectId,
}
fn armor_board(
    aura_first: bool,
    with_reknit: bool,
    name: &str,
    oracle: &str,
) -> PlanarCleansingBoard {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let early = (!aura_first).then(|| s.add_creature(P0, "Grizzly Bears", 2, 2).id());
    let umbra = s
        .add_enchantment_from_oracle(P0, "Hyena Umbra", HYENA_UMBRA)
        .with_subtypes(vec!["Aura"])
        .id();
    let host = early.unwrap_or_else(|| s.add_creature(P0, "Grizzly Bears", 2, 2).id());
    s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    s.add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID);
    let reknit = with_reknit.then(|| {
        s.add_spell_to_hand_from_oracle(P0, "Reknit", true, REKNIT)
            .id()
    });
    let cleansing = s
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .id();
    let mut runner = s.build();
    engine::game::effects::attach::attach_to(runner.state_mut(), umbra, host);
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(runner.state().objects[&umbra].has_keyword(&Keyword::TotemArmor));
    let position = |id| {
        runner
            .state()
            .battlefield
            .iter()
            .position(|o| *o == id)
            .unwrap()
    };
    assert_eq!(position(umbra) < position(host), aura_first);
    if let Some(reknit) = reknit {
        runner
            .cast(reknit)
            .target_object(umbra)
            .replacement_choice(0)
            .resolve();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().objects[&umbra]
            .replacement_definitions
            .as_slice()
            .iter()
            .any(|r| r.shield_kind.is_shield()));
    }
    PlanarCleansingBoard {
        runner,
        host,
        umbra,
        cleansing,
    }
}
fn planar_cleansing_board(aura_first: bool, with_reknit: bool) -> PlanarCleansingBoard {
    armor_board(
        aura_first,
        with_reknit,
        "Planar Cleansing",
        "Destroy all nonland permanents.",
    )
}
fn planar_case(aura_first: bool, shield: bool) {
    let mut b = planar_cleansing_board(aura_first, shield);
    let events = b
        .runner
        .cast(b.cleansing)
        .replacement_choice(0)
        .resolve()
        .events()
        .to_vec();
    let events = finish(&mut b.runner, events);
    assert_eq!(b.runner.state().objects[&b.host].zone, Zone::Battlefield);
    assert_eq!(destroyed_reports(&events, b.host), 0);
    assert_eq!(
        b.runner.state().objects[&b.umbra].zone,
        if shield {
            Zone::Battlefield
        } else {
            Zone::Exile
        }
    );
    assert_eq!(destroyed_reports(&events, b.umbra), usize::from(!shield));
    assert_eq!(regenerated_reports(&events, b.umbra), usize::from(shield));
    if shield {
        assert!(b.runner.state().objects[&b.umbra].tapped);
        assert!(!b.runner.state().objects[&b.umbra]
            .replacement_definitions
            .as_slice()
            .iter()
            .any(|r| r.shield_kind.is_shield() && !r.is_consumed));
        assert!(!events.iter().any(
            |e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == b.umbra)
        ));
    }
}
#[test]
fn planar_cleansing_reknit_saves_the_aura_in_host_first_order() {
    planar_case(false, true);
}
#[test]
fn planar_cleansing_reknit_saves_the_aura_in_aura_first_order() {
    planar_case(true, true);
}
#[test]
fn planar_cleansing_reports_the_aura_once_in_host_first_order() {
    planar_case(false, false);
}
#[test]
fn planar_cleansing_reports_the_aura_once_in_aura_first_order() {
    planar_case(true, false);
}

#[test]
fn paused_nested_umbra_destruction_reports_exactly_once() {
    let mut b = armor_board(false, false, "Day of Judgment", "Destroy all creatures.");
    let (host, aura, day) = (b.host, b.umbra, b.cleansing);
    let events = b.runner.cast(day).resolve().events().to_vec();
    let WaitingFor::ReplacementChoice { .. } = b.runner.state().waiting_for else {
        panic!("Aura move must pause");
    };
    for restored in [false, true] {
        if restored {
            restore(&mut b.runner);
        }
        let staged = b
            .runner
            .state()
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap();
        let member = staged
            .members
            .iter()
            .find(|member| member.identity.object_id == aura)
            .unwrap();
        let Some(engine::types::proposed_event::ProposedEvent::Destroy {
            object_id,
            source,
            cant_regenerate: false,
            applied,
        }) = &member.approved_outer
        else {
            panic!("Aura owns its exact outer approval")
        };
        assert_eq!(*object_id, aura);
        assert_eq!(*source, Some(day));
        assert!(applied.contains(
            &engine::types::proposed_event::AppliedReplacementKey::object(aura, u64::MAX - 2)
        ));
        assert!(b
            .runner
            .state()
            .pending_replacement
            .as_ref()
            .unwrap()
            .destroy_provenance
            .is_none());
        assert_eq!(destroyed_reports(&events, aura), 0);
    }
    let events = finish(&mut b.runner, events);
    assert_eq!(b.runner.state().objects[&aura].zone, Zone::Exile);
    assert_eq!(b.runner.state().objects[&host].zone, Zone::Battlefield);
    assert_eq!(destroyed_reports(&events, aura), 1);
    assert_eq!(destroyed_reports(&events, host), 0);
}

// Codec eligibility controls, not historical-writer fixtures.
#[test]
fn member_owned_raw_armor_pause_restores_both_delivery_boundaries() {
    use engine::types::game_state::{GameState, ReplacementChoiceKind};
    use engine::types::proposed_event::ProposedEvent;
    use engine::types::resolution::DESTRUCTION_PROVENANCE_RESTORE_ERROR;

    let mut b = armor_board(false, false, "Day of Judgment", "Destroy all creatures.");
    let (host, aura, day) = (b.host, b.umbra, b.cleansing);
    b.runner.cast(day).resolve();
    let state = b.runner.state();
    let pending = state.pending_replacement.as_ref().unwrap();
    assert!(matches!(
        &pending.proposed,
        ProposedEvent::ZoneChange {
            object_id,
            from: Zone::Battlefield,
            to: Zone::Graveyard,
            cause: Some(source),
            ..
        } if *object_id == aura && *source == day
    ));
    assert!(pending.destroy_provenance.is_none());
    assert!(pending.sacrifice_provenance.is_none());
    let WaitingFor::ReplacementChoice {
        player,
        kind: ReplacementChoiceKind::Order,
        candidates,
        ..
    } = &state.waiting_for
    else {
        panic!("the armor child's graveyard move must ask for redirect order")
    };
    assert_eq!(*player, P0);
    assert_eq!(candidates.len(), 2);
    let owner = state.active_batch_delivery().unwrap();
    let staged = owner.staged.as_ref().unwrap();
    let member = staged
        .members
        .iter()
        .find(|member| member.identity.object_id == aura)
        .unwrap();
    let outer = member.approved_outer.clone().unwrap();
    assert!(matches!(
        &outer,
        ProposedEvent::Destroy { object_id, source: Some(source), .. }
            if *object_id == aura && *source == day
    ));
    assert_eq!(staged.asking, Some(member.identity));
    assert_eq!(
        owner.paused_current.as_ref().unwrap().member,
        member.identity
    );
    assert_eq!(
        &owner.paused_current.as_ref().unwrap().expected_event,
        pending.delivery_boundary_event()
    );

    let assert_refused = |state: &GameState| {
        let raw = serde_json::to_value(state).unwrap();
        let error = serde_json::from_value::<PersistedGameState>(raw)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(DESTRUCTION_PROVENANCE_RESTORE_ERROR),
            "{error}"
        );
    };
    for pin_outer in [false, true] {
        let mut candidate = state.clone();
        if pin_outer {
            // Keep both copies of the owner key exact; only its event shape changes.
            candidate
                .pending_replacement
                .as_mut()
                .unwrap()
                .delivery_boundary = Some(Box::new(ReplacementBoundary::Event(outer.clone())));
            candidate
                .active_batch_delivery_mut()
                .unwrap()
                .paused_current
                .as_mut()
                .unwrap()
                .expected_event = outer.clone();
            let mut wrong_subject = candidate.clone();
            let pending = wrong_subject.pending_replacement.as_mut().unwrap();
            let Some(ReplacementBoundary::Event(ProposedEvent::Destroy { object_id, .. })) =
                pending.delivery_boundary.as_deref_mut()
            else {
                unreachable!()
            };
            *object_id = host;
            let boundary = pending.delivery_boundary_event().clone();
            wrong_subject
                .active_batch_delivery_mut()
                .unwrap()
                .paused_current
                .as_mut()
                .unwrap()
                .expected_event = boundary;
            assert_refused(&wrong_subject);
        }
        let raw = serde_json::to_value(&candidate).unwrap();
        assert!(raw.get("resolution_state_version").is_none());
        assert!(raw.get("resolution_stack").is_some());
        let restored = serde_json::from_value::<PersistedGameState>(raw)
            .expect("the exact owning staged approval authorizes undeclared raw ingress")
            .into_game_state()
            .unwrap();
        assert_eq!(restored.pending_replacement, candidate.pending_replacement);
        assert_eq!(
            restored.active_batch_delivery(),
            candidate.active_batch_delivery()
        );
        assert_eq!(restored.resolution_stack, candidate.resolution_stack);
        assert_eq!(restored.waiting_for, candidate.waiting_for);

        let mut no_authority = candidate.clone();
        no_authority
            .active_batch_delivery_mut()
            .unwrap()
            .staged
            .as_mut()
            .unwrap()
            .members
            .iter_mut()
            .find(|member| member.identity.object_id == aura)
            .unwrap()
            .approved_outer = None;
        assert_refused(&no_authority);

        // An approval on another member cannot authorize the asking Aura.
        let mut sibling_outer = outer.clone();
        let ProposedEvent::Destroy { object_id, .. } = &mut sibling_outer else {
            unreachable!()
        };
        *object_id = host;
        no_authority
            .active_batch_delivery_mut()
            .unwrap()
            .staged
            .as_mut()
            .unwrap()
            .members
            .iter_mut()
            .find(|member| member.identity.object_id == host)
            .unwrap()
            .approved_outer = Some(sibling_outer);
        assert_refused(&no_authority);
    }
}

#[test]
fn reknit_regenerates_the_aura_and_the_armor_reports_nothing() {
    let mut b = armor_board(false, true, "Day of Judgment", "Destroy all creatures.");
    let events = b
        .runner
        .cast(b.cleansing)
        .replacement_choice(0)
        .resolve()
        .events()
        .to_vec();
    let events = finish(&mut b.runner, events);
    assert_eq!(regenerated_reports(&events, b.umbra), 1);
    assert_eq!(destroyed_reports(&events, b.umbra), 0);
    assert_eq!(destroyed_reports(&events, b.host), 0);
    assert!(b.runner.state().objects[&b.umbra].tapped);
    for id in [b.host, b.umbra] {
        assert_eq!(b.runner.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_eq!(
        b.runner.state().objects[&b.umbra].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(b.host))
    );
    assert!(b.runner.state().objects[&b.umbra]
        .replacement_definitions
        .as_slice()
        .iter()
        .all(|r| !matches!(
            r.shield_kind,
            engine::types::ability::ShieldKind::Regeneration
        ) || r.is_consumed));
}

fn recursive_case(shield: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_land_from_oracle(P0, "Mishra's Factory", FACTORY).id();
    let grant = StaticDefinition::continuous()
        .affected(TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Subtype("Aura".into())],
            controller: None,
            properties: vec![FilterProp::AttachedTo {
                to: AttachmentReferent::Host {
                    filter: Box::new(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Permanent],
                        controller: Some(ControllerRef::You),
                        properties: vec![],
                    })),
                },
            }],
        }))
        .modifications(vec![ContinuousModification::AddKeyword {
            keyword: Keyword::TotemArmor,
        }]);
    let mut mystic = s.add_creature(P0, "Umbra Mystic", 2, 2);
    mystic.with_static_definition(grant);
    let _oracle = MYSTIC;
    let a = s
        .add_enchantment_from_oracle(P0, "Faith's Fetters", FETTERS)
        .with_subtypes(vec!["Aura"])
        .id();
    let b = s
        .add_enchantment_from_oracle(P1, "Faith's Fetters", FETTERS)
        .with_subtypes(vec!["Aura"])
        .id();
    s.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
    s.add_enchantment_from_oracle(P0, "Leyline of the Void", LEYLINE_OF_THE_VOID);
    let reknit = shield.then(|| {
        s.add_spell_to_hand_from_oracle(P0, "Reknit", true, REKNIT)
            .id()
    });
    let vindicate = s
        .add_spell_to_hand_from_oracle(P0, "Vindicate", false, "Destroy target permanent.")
        .id();
    let mut runner = s.build();
    engine::game::effects::attach::attach_to(runner.state_mut(), a, host);
    engine::game::effects::attach::attach_to(runner.state_mut(), b, a);
    engine::game::layers::flush_layers(runner.state_mut());
    for id in [a, b] {
        assert!(runner.state().objects[&id].has_keyword(&Keyword::TotemArmor));
    }
    if let Some(reknit) = reknit {
        runner.cast(reknit).target_object(b).resolve();
    }
    let events = runner
        .cast(vindicate)
        .target_object(host)
        .resolve()
        .events()
        .to_vec();
    if !shield {
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!("terminal Aura redirect must pause");
        };
        assert_eq!(*player, P1);
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            runner
                .state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .proposed
                .affected_object_id(),
            Some(b)
        );
        restore(&mut runner);
    } else {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().pending_replacement.is_none());
    }
    let events = finish(&mut runner, events);
    for id in [host, a] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert_eq!(destroyed_reports(&events, id), 0);
    }
    assert_eq!(destroyed_reports(&events, b), usize::from(!shield));
    if shield {
        assert_eq!(regenerated_reports(&events, b), 1);
        assert!(runner.state().objects[&b].tapped);
        assert_eq!(runner.state().objects[&b].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&a].attached_to,
            Some(engine::game::game_object::AttachTarget::Object(host))
        );
        assert_eq!(
            runner.state().objects[&b].attached_to,
            Some(engine::game::game_object::AttachTarget::Object(a))
        );
        assert!(runner.state().objects[&b]
            .replacement_definitions
            .as_slice()
            .iter()
            .all(|r| !matches!(
                r.shield_kind,
                engine::types::ability::ShieldKind::Regeneration
            ) || r.is_consumed));
    } else {
        assert_eq!(runner.state().objects[&b].zone, Zone::Exile);
        assert!(events.iter().any(|e| matches!(e, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == b && *source == vindicate)));
    }
}
#[test]
fn recursive_mystic_armor_reports_only_the_terminal_fetters_after_restore() {
    recursive_case(false);
}
#[test]
fn recursive_mystic_armor_consults_reknit_on_the_terminal_fetters() {
    recursive_case(true);
}

/// Direct-SBA supplement: no printed damage producer is claimed by this setup.
#[test]
fn one_reknit_shield_handles_lethal_and_deathtouch_in_one_check() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let reknit = s
        .add_spell_to_hand_from_oracle(P0, "Reknit", true, REKNIT)
        .id();
    let mut runner = s.build();
    runner.cast(reknit).target_object(bear).resolve();
    let object = runner.state_mut().objects.get_mut(&bear).unwrap();
    object.set_damage_marked(2);
    object.dealt_deathtouch_damage = true;
    let mut events = vec![];
    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(regenerated_reports(&events, bear), 1);
    assert_eq!(destroyed_reports(&events, bear), 0);
    let object = &runner.state().objects[&bear];
    assert_eq!(object.damage_marked(Reader::Outside), 0);
    assert!(!object.dealt_deathtouch_damage);
    assert!(!object
        .replacement_definitions
        .as_slice()
        .iter()
        .any(|r| r.shield_kind.is_shield() && !r.is_consumed));
}

/// CR 702.89a: armor removes damage without tapping or removing the blocker.
#[test]
fn doom_blade_umbra_keeps_its_host_blocking() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = s.add_creature(P1, "Hill Giant", 3, 3).id();
    let aura = s
        .add_enchantment_from_oracle(P0, "Hyena Umbra", HYENA_UMBRA)
        .with_subtypes(vec!["Aura"])
        .id();
    let doom = s
        .add_spell_to_hand_from_oracle(P0, "Doom Blade", true, "Destroy target nonblack creature.")
        .id();
    let mut runner = s.build();
    engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
    engine::game::layers::flush_layers(runner.state_mut());
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(giant, engine::game::combat::AttackTarget::Player(P0))])
        .unwrap();
    // CR 508.2 + CR 117.4 + CR 509.1: pass the attackers' priority
    // window before submitting the blockers turn-based action.
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player, .. } if player == P0
    ));
    runner.declare_blockers(&[(host, giant)]).unwrap();
    assert!(runner.state().combat.as_ref().unwrap().blocker_to_attacker[&host].contains(&giant));
    // Direct-state nonlethal damage supplement, not a printed damage producer.
    runner
        .state_mut()
        .objects
        .get_mut(&host)
        .unwrap()
        .set_damage_marked(1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    runner.act(GameAction::PassPriority).unwrap();
    let events = runner
        .cast(doom)
        .target_object(host)
        .resolve()
        .events()
        .to_vec();
    assert_eq!(destroyed_reports(&events, aura), 1);
    assert_eq!(destroyed_reports(&events, host), 0);
    assert_eq!(
        runner.state().objects[&host].damage_marked(Reader::Outside),
        0
    );
    assert!(!runner.state().objects[&host].tapped);
    assert!(runner.state().combat.as_ref().unwrap().blocker_to_attacker[&host].contains(&giant));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
