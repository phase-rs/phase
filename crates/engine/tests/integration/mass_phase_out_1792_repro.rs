//! [#1792](https://github.com/phase-rs/phase/issues/1792): mass phase-out must mark
//! attached Equipment as indirectly phased out when its host is in the target set.

use engine::game::effects::attach::attach_to;
use engine::game::effects::phase_out::resolve;
use engine::game::game_object::{AttachTarget, PhaseOutCause, PhaseStatus};
use engine::game::layers::flush_layers;
use engine::game::phasing::{execute_untap_step_phasing, phase_out_object};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::create_object;
use engine::types::ability::{ControllerRef, Effect, ResolvedAbility, TargetFilter, TypedFilter};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

fn setup_creature(state: &mut GameState, name: &str, controller: PlayerId) -> ObjectId {
    let id = create_object(
        state,
        CardId(1),
        controller,
        name.to_string(),
        Zone::Battlefield,
    );
    if let Some(obj) = state.objects.get_mut(&id) {
        obj.card_types.core_types = vec![CoreType::Creature];
    }
    id
}

fn setup_equipment(
    state: &mut GameState,
    name: &str,
    controller: PlayerId,
    host: ObjectId,
) -> ObjectId {
    let id = create_object(
        state,
        CardId(2),
        controller,
        name.to_string(),
        Zone::Battlefield,
    );
    if let Some(obj) = state.objects.get_mut(&id) {
        obj.card_types.core_types = vec![CoreType::Artifact];
        obj.card_types.subtypes = vec!["Equipment".to_string()];
        obj.attached_to = Some(host.into());
    }
    if let Some(host_obj) = state.objects.get_mut(&host) {
        host_obj.attachments.push(id);
    }
    id
}

#[test]
fn mass_phase_out_leaves_equipment_indirect_when_host_in_set() {
    let mut state = GameState::new_two_player(42);
    let creature = setup_creature(&mut state, "Bear", PlayerId(0));
    let equipment = setup_equipment(&mut state, "Bonesplitter", PlayerId(0), creature);
    let source = create_object(
        &mut state,
        CardId(9),
        PlayerId(0),
        "Teferi".to_string(),
        Zone::Battlefield,
    );

    let ability = ResolvedAbility::new(
        Effect::PhaseOut {
            target: TargetFilter::Typed(TypedFilter::permanent().controller(ControllerRef::You)),
            scope: engine::types::ability::EffectScope::All,
        },
        vec![],
        source,
        PlayerId(0),
    );

    let mut events = Vec::new();
    resolve(&mut state, &ability, &mut events).expect("mass phase out");

    assert!(matches!(
        state.objects[&creature].phase_status,
        PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly
        }
    ));
    assert!(
        matches!(
            state.objects[&equipment].phase_status,
            PhaseStatus::PhasedOut {
                cause: PhaseOutCause::Indirectly
            }
        ),
        "equipment must be indirectly phased (CR 702.26h), got {:?}",
        state.objects[&equipment].phase_status
    );
}

#[test]
fn direct_pass_after_indirect_does_not_promote_attachment_to_direct() {
    let mut state = GameState::new_two_player(42);
    let creature = setup_creature(&mut state, "Bear", PlayerId(0));
    let equipment = setup_equipment(&mut state, "Bonesplitter", PlayerId(0), creature);
    let mut events = Vec::new();

    phase_out_object(&mut state, equipment, PhaseOutCause::Directly, &mut events);
    phase_out_object(&mut state, creature, PhaseOutCause::Directly, &mut events);

    assert!(matches!(
        state.objects[&equipment].phase_status,
        PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Indirectly
        }
    ));
}

#[test]
fn indirect_equipment_phases_in_with_host_on_untap() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    let creature = setup_creature(&mut state, "Bear", PlayerId(0));
    let equipment = setup_equipment(&mut state, "Bonesplitter", PlayerId(0), creature);
    let source = create_object(
        &mut state,
        CardId(10),
        PlayerId(0),
        "Teferi".to_string(),
        Zone::Battlefield,
    );

    let ability = ResolvedAbility::new(
        Effect::PhaseOut {
            target: TargetFilter::Typed(TypedFilter::permanent().controller(ControllerRef::You)),
            scope: engine::types::ability::EffectScope::All,
        },
        vec![],
        source,
        PlayerId(0),
    );

    let mut events = Vec::new();
    resolve(&mut state, &ability, &mut events).expect("mass phase out");
    events.clear();

    execute_untap_step_phasing(&mut state, &mut events);

    assert!(state.objects[&creature].is_phased_in());
    assert!(
        state.objects[&equipment].is_phased_in(),
        "equipment must phase in with host (CR 702.26i)"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::PermanentPhasedIn { object_id } if *object_id == equipment
    )));
}

/// Sets up the common board: P0 active in turn 2's precombat main, with six
/// filler cards on top of each library so turns through 6 never deck out.
fn common_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cards = [
        "Library One",
        "Library Two",
        "Library Three",
        "Library Four",
        "Library Five",
        "Library Six",
    ];
    scenario.with_library_top(P0, &cards);
    scenario.with_library_top(P1, &cards);
    scenario
}

/// Adds `count` mana of one type to `player`'s pool.
fn fund(runner: &mut GameRunner, player: PlayerId, mana: ManaType, count: usize) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .expect("player exists")
        .mana_pool;
    for _ in 0..count {
        pool.add(ManaUnit::new(mana, ObjectId(0), false, vec![]));
    }
}

fn refresh_layers(runner: &mut GameRunner) {
    runner.state_mut().layers_dirty.mark_full();
    flush_layers(runner.state_mut());
}

/// Attaches as fixture setup, settles layers, and asserts the link.
fn attach_links(runner: &mut GameRunner, attachment: ObjectId, host: ObjectId) {
    let _ = attach_to(runner.state_mut(), attachment, host);
    assert_eq!(
        runner.state().objects[&attachment].attached_to,
        Some(AttachTarget::Object(host)),
        "attachment must point at its host"
    );
    assert!(
        runner.state().objects[&host]
            .attachments
            .contains(&attachment),
        "host must list its attachment"
    );
    refresh_layers(runner);
}

fn battlefield_position(runner: &GameRunner, id: ObjectId) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .position(|&candidate| candidate == id)
        .expect("object must be on the battlefield")
}

fn phase_out_pairs(events: &[GameEvent]) -> Vec<(ObjectId, bool)> {
    events
        .iter()
        .filter_map(|event| {
            if let GameEvent::PermanentPhasedOut {
                object_id,
                indirect,
            } = event
            {
                Some((*object_id, *indirect))
            } else {
                None
            }
        })
        .collect()
}

fn phased_in_ids(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| {
            if let GameEvent::PermanentPhasedIn { object_id } = event {
                Some(*object_id)
            } else {
                None
            }
        })
        .collect()
}

/// Passes priority until P0's upkeep of `target_turn`, declaring no attackers
/// and answering discard choices; returns every event along the way.
fn advance_to_p0_upkeep(runner: &mut GameRunner, target_turn: u32) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..80 {
        if runner.state().turn_number == target_turn
            && runner.state().active_player == P0
            && runner.state().phase == Phase::Upkeep
        {
            return events;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            events.extend(runner.pass_holding_team().expect("passing must succeed"));
            continue;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DiscardChoice { count, cards, .. } => GameAction::SelectCards {
                cards: cards.iter().take(*count).copied().collect(),
            },
            other => panic!(
                "unexpected prompt in {:?} on turn {}: {other:?}",
                runner.state().phase,
                runner.state().turn_number
            ),
        };
        events.extend(runner.act(action).expect("passing must succeed").events);
    }
    panic!(
        "never reached P0's upkeep on turn {target_turn}; at turn {} {:?}",
        runner.state().turn_number,
        runner.state().phase
    );
}

/// CR 702.26h: the untap batch settles every root before emitting, so Shuko's
/// event reads the final indirect status Imp's cascade gives it.
#[test]
fn untap_attachment_entered_before_host_reports_indirect() {
    let db = load_db().expect("phasing regression requires the card database");
    let mut scenario = common_scenario();
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let imp = scenario.add_real_card(P0, "Teferi's Imp", Zone::Battlefield, db);
    let curse = scenario.add_real_card(P0, "Teferi's Curse", Zone::Hand, db);
    let mut runner = scenario.build();

    fund(&mut runner, P0, ManaType::Blue, 2);
    runner.cast(curse).target_object(shuko).resolve();
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Object(shuko)),
        "the cast Aura must enchant Shuko"
    );
    attach_links(&mut runner, shuko, imp);
    assert!(
        runner.state().objects[&shuko].has_keyword(&Keyword::Phasing),
        "the Curse grants Shuko phasing"
    );
    assert!(
        battlefield_position(&runner, shuko) < battlefield_position(&runner, imp),
        "Shuko must precede Imp to exercise the ordering"
    );

    let turn4_events = advance_to_p0_upkeep(&mut runner, 4);
    assert_eq!(runner.state().turn_number, 4);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    // CR 502.4: the Imp's phase-out trigger waits on the stack now.
    assert_eq!(
        phase_out_pairs(&turn4_events),
        vec![(shuko, true), (curse, true), (imp, false)]
    );
    for id in [shuko, curse, imp] {
        assert!(
            runner.state().objects[&id].is_phased_out(),
            "all three permanents must be phased out at turn 4"
        );
    }

    let turn6_events = advance_to_p0_upkeep(&mut runner, 6);
    assert_eq!(runner.state().turn_number, 6);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(phased_in_ids(&turn6_events), vec![imp, shuko, curse]);
    assert!(
        phase_out_pairs(&turn6_events).is_empty(),
        "turn 6 phases nothing out"
    );
    for id in [shuko, curse, imp] {
        assert!(
            runner.state().objects[&id].is_phased_in(),
            "all three permanents must be phased in at turn 6"
        );
    }
}

/// Same board with Imp added first: the flags and phase-in order are
/// unchanged by battlefield order.
#[test]
fn untap_indirect_flag_is_independent_of_battlefield_order() {
    let db = load_db().expect("phasing regression requires the card database");
    let mut scenario = common_scenario();
    let imp = scenario.add_real_card(P0, "Teferi's Imp", Zone::Battlefield, db);
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let curse = scenario.add_real_card(P0, "Teferi's Curse", Zone::Hand, db);
    let mut runner = scenario.build();

    fund(&mut runner, P0, ManaType::Blue, 2);
    runner.cast(curse).target_object(shuko).resolve();
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Object(shuko)),
        "the cast Aura must enchant Shuko"
    );
    attach_links(&mut runner, shuko, imp);
    assert!(
        runner.state().objects[&shuko].has_keyword(&Keyword::Phasing),
        "the Curse grants Shuko phasing"
    );
    assert!(
        battlefield_position(&runner, imp) < battlefield_position(&runner, shuko),
        "Imp must precede Shuko to exercise reverse order"
    );

    let turn4_events = advance_to_p0_upkeep(&mut runner, 4);
    assert_eq!(runner.state().turn_number, 4);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        phase_out_pairs(&turn4_events),
        vec![(imp, false), (shuko, true), (curse, true)]
    );

    let turn6_events = advance_to_p0_upkeep(&mut runner, 6);
    assert_eq!(runner.state().turn_number, 6);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(phased_in_ids(&turn6_events), vec![imp, shuko, curse]);
    assert!(
        phase_out_pairs(&turn6_events).is_empty(),
        "turn 6 phases nothing out"
    );
}

/// Indirectness follows membership in the phasing set, not the attachment
/// link: Bears is equipped but has no phasing.
#[test]
fn untap_indirectness_follows_the_phasing_set() {
    let db = load_db().expect("phasing regression requires the card database");
    let mut scenario = common_scenario();
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let curse = scenario.add_real_card(P0, "Teferi's Curse", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Object(shuko)),
        "the sole legal host auto-attaches the Aura on entry"
    );
    assert!(runner.state().objects[&shuko].attachments.contains(&curse));
    attach_links(&mut runner, shuko, bears);
    assert!(
        runner.state().objects[&shuko].has_keyword(&Keyword::Phasing),
        "the Curse grants Shuko phasing"
    );

    let mut events = Vec::new();
    execute_untap_step_phasing(runner.state_mut(), &mut events);
    // CR 702.26a phases out Shuko, not Bears; CR 702.26g takes the Curse with Shuko.
    assert_eq!(
        phase_out_pairs(&events),
        vec![(shuko, false), (curse, true)]
    );
    assert!(
        runner.state().objects[&bears].is_phased_in(),
        "Bears has no phasing and stays phased in"
    );
}

/// A phasing Equipment attached to nothing phases out directly, and the Curse
/// on it indirectly.
#[test]
fn untap_phasing_equipment_alone_stays_direct() {
    let db = load_db().expect("phasing regression requires the card database");
    let mut scenario = common_scenario();
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let curse = scenario.add_real_card(P0, "Teferi's Curse", Zone::Battlefield, db);
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Object(shuko)),
        "the sole legal host auto-attaches the Aura on entry"
    );
    refresh_layers(&mut runner);
    assert!(
        runner.state().objects[&shuko].has_keyword(&Keyword::Phasing),
        "the Curse grants Shuko phasing"
    );

    let mut events = Vec::new();
    execute_untap_step_phasing(runner.state_mut(), &mut events);
    // CR 702.26a phases out Shuko directly; CR 702.26g phases out its Aura indirectly.
    assert_eq!(
        phase_out_pairs(&events),
        vec![(shuko, false), (curse, true)]
    );
}

/// The host filter in `resolve` keeps the host's event first even though the
/// attachment precedes it on the battlefield.
#[test]
fn mass_phase_out_keeps_host_before_attachment_event_order() {
    let db = load_db().expect("phasing regression requires the card database");
    let mut scenario = common_scenario();
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let prot = scenario.add_real_card(P0, "Teferi's Protection", Zone::Hand, db);
    let mut runner = scenario.build();

    assert!(
        battlefield_position(&runner, shuko) < battlefield_position(&runner, bears),
        "Shuko must precede Bears in battlefield order"
    );
    attach_links(&mut runner, shuko, bears);

    fund(&mut runner, P0, ManaType::White, 3);
    let outcome = runner.cast(prot).resolve();
    // CR 702.26g and CR 702.26h make Shuko's simultaneous phase-out indirect.
    // Host-first event order is an engine convention, not a rules requirement.
    assert_eq!(
        phase_out_pairs(outcome.events()),
        vec![(bears, false), (shuko, true)],
        "the host's event must come before the attachment's"
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Teferi's Protection must resolve back to priority"
    );
    assert!(
        outcome.state().stack.is_empty(),
        "the stack must be empty after resolution"
    );
    assert!(matches!(
        outcome.state().objects[&bears].phase_status,
        PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly
        }
    ));
    assert!(matches!(
        outcome.state().objects[&shuko].phase_status,
        PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Indirectly
        }
    ));
}

/// A gap chain (Curse on P1's Shuko on P0's Bears) needs the whole batch to
/// settle before the Curse's event reports indirect.
#[test]
fn mass_phase_out_batch_corrects_gap_chain_attachment() {
    let db = load_db().expect("phasing regression requires the card database");
    let mut scenario = common_scenario();
    let shuko = scenario.add_real_card(P1, "Shuko", Zone::Battlefield, db);
    let curse = scenario.add_real_card(P0, "Teferi's Curse", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let prot = scenario.add_real_card(P0, "Teferi's Protection", Zone::Hand, db);
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Object(shuko)),
        "the sole legal host auto-attaches the Aura on entry"
    );
    assert!(runner.state().objects[&shuko].attachments.contains(&curse));
    attach_links(&mut runner, shuko, bears);
    assert!(
        runner.state().objects[&shuko].has_keyword(&Keyword::Phasing),
        "the Curse grants Shuko phasing"
    );
    assert_eq!(runner.state().objects[&curse].controller, P0);
    assert_eq!(runner.state().objects[&shuko].controller, P1);
    assert_eq!(runner.state().objects[&bears].controller, P0);
    assert!(
        battlefield_position(&runner, shuko) < battlefield_position(&runner, curse)
            && battlefield_position(&runner, curse) < battlefield_position(&runner, bears),
        "Shuko, Curse, Bears must be in that battlefield order"
    );

    fund(&mut runner, P0, ManaType::White, 3);
    let outcome = runner.cast(prot).resolve();
    // CR 702.26g cascades from Bears through Shuko; under CR 702.26h the Curse
    // only phases out indirectly, though the spell would otherwise phase it
    // out directly. The engine retains the Curse's first encounter position
    // when correcting its flag.
    assert_eq!(
        phase_out_pairs(outcome.events()),
        vec![(curse, true), (bears, false), (shuko, true)]
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Teferi's Protection must resolve back to priority"
    );
    assert!(
        outcome.state().stack.is_empty(),
        "the stack must be empty after resolution"
    );
    assert!(matches!(
        outcome.state().objects[&curse].phase_status,
        PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Indirectly
        }
    ));
    assert!(matches!(
        outcome.state().objects[&bears].phase_status,
        PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly
        }
    ));
    assert!(matches!(
        outcome.state().objects[&shuko].phase_status,
        PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Indirectly
        }
    ));
}
