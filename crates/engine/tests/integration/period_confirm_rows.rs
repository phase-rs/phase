//! CR 733.2a: the confirmer's replay of a trace candidate, and the cover it certifies on.

use engine::analysis::decision_template::{
    ChoicePoint, DecisionPointKind, IterationCount, PinnedDecision, ReplayMode,
};
use engine::analysis::loop_check::{LoopCertificate, ShortcutResponse, WinKind};
use engine::analysis::loop_states_equal_modulo_resources;
use engine::analysis::resource::{
    history_covers_for_tests, CounterClass, FodderCoverRefusal, ObjectChange, ObjectClass,
    ObjectGrowthVerdict, PeriodObjectChange, RecurrenceCover, ResourceAxis, SignatureScope,
};
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::derived_views::{derive_views, UnboundedFamily};
use engine::game::effects::attach::{attach_to, attach_to_player};
use engine::game::engine::{certify_object_growth_frames_for_tests, EngineError};
use engine::game::functioning_abilities::active_trigger_definitions;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, resolve_interaction_response,
    submit_interaction,
};
use engine::game::keywords::effective_foretell_cost;
use engine::game::log::resolve_log_entries;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{self, play_trace_counters};
use engine::game::period_confirm::{
    confirm_for_tests, performed_for_tests, OfferRefusal, OutcomeSource, PeriodPerformance,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::game::zones::{add_to_zone, remove_from_zone};
use engine::game::{play_trace_view, EntryKind, NamedSpan, NamingCause, PeriodReach, SpanSource};
use engine::types::ability::{
    AbilityKind, CastingPermission, ChosenAttribute, ContinuousModification,
    DelayedTriggerCondition, Effect, ResolvedAbility, TargetRef,
};
use engine::types::actions::{GameAction, ResolveAllConsentDecision, ResolveAllScope};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, LossReason};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoMayChoice, CastPaymentMode, GameEnd, GameEndCause, GameState, LoopDetectionMode,
    ManaChoice, MayTriggerAutoChoiceScope, MayTriggerAutoChoiceSelector, PersistedGameState,
    StackEntryKind, WaitingFor, YieldTarget,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionOpportunity, InteractionOpportunityResponse, InteractionResponse,
    InteractionResponseSpec, InteractionSessionId, InteractionShortcutDecision,
    InteractionShortcutPin, InteractionShortcutPoint, InteractionShortcutPointKind,
    InteractionShortcutPreviewFamily, InteractionSubmission, ViewerInteraction,
};
use engine::types::keywords::Keyword;
use engine::types::log::LogSegment;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::match_config::{MatchConfig, MatchPhase, MatchType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::JournalRetention;
use engine::types::zones::Zone;

use crate::food_chain_board::{self, BoardCMember};
use crate::loop_period_remade_token_source::{markers, take_recorded};
use crate::play_trace::{
    ability, activate, altar_board, answer, cast, chooses_color, is_offer, names, place, settle,
};
use crate::support::shared_card_db;

fn act(runner: &mut GameRunner, action: GameAction) {
    act_events(runner, action);
}

fn act_events(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    let shown = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{shown} rejected: {error:?}"))
        .events
}

fn activated_index(state: &GameState, id: ObjectId) -> usize {
    state.objects[&id]
        .abilities
        .iter()
        .position(|a| a.kind == AbilityKind::Activated)
        .expect("an activated ability")
}

/// Passes priority until the stack is empty, answering every target prompt with `target`.
fn resolve_stack(runner: &mut GameRunner, target: ObjectId) {
    for _ in 0..40 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => act(
                runner,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                },
            ),
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("the stack did not empty");
}

/// CR 701.21a: Kiki-Jiki's "Sacrifice it at the beginning of the next end step" sacrifices the
/// copy only while its creator controls it; Ray of Command's controller keeps it.
#[test]
fn a_control_changed_kiki_copy_survives_its_delayed_sacrifice() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let ray = scenario.add_real_card(P1, "Ray of Command", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let index = activated_index(runner.state(), kiki);
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: kiki,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    resolve_stack(&mut runner, bears);
    let copy = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].is_token)
        .expect("Kiki-Jiki made a copy");
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    act(&mut runner, GameAction::PassPriority);
    assert!(matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1));
    let card_id = runner.state().objects[&ray].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: ray,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
    resolve_stack(&mut runner, copy);
    assert_eq!(runner.state().objects[&copy].controller, P1);

    for _ in 0..40 {
        let state = runner.state();
        if state.phase == Phase::End
            && state.delayed_triggers.is_empty()
            && !state
                .stack
                .iter()
                .any(|e| matches!(e.kind, StackEntryKind::TriggeredAbility { .. }))
        {
            break;
        }
        let action = match state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            _ => GameAction::PassPriority,
        };
        act(&mut runner, action);
    }
    let state = runner.state();
    assert!(
        state.phase == Phase::End && state.delayed_triggers.is_empty() && state.stack.is_empty(),
        "reach: the delayed sacrifice resolved in the end step"
    );
    assert!(state.battlefield.contains(&copy));
    assert_eq!(state.objects[&copy].controller, P1);
    assert!(state.players.iter().all(|p| !p.graveyard.contains(&copy)));
}

/// The confirmer's verdict on the latest span the trace names at `state`.
fn latest_verdict(state: &GameState) -> Result<Vec<String>, OfferRefusal> {
    confirm_for_tests(state)
        .pop()
        .expect("the trace names a span")
        .1
}

/// Kiki-Jiki, Mirror Breaker ("{T}: Create a token that's a copy of target nonlegendary creature
/// you control, except it has haste. Sacrifice it at the beginning of the next end step.") beside
/// `copied`, whose copies' enters trigger untaps Kiki-Jiki.
fn kiki_copy_board(copied: &str) -> Option<(GameRunner, ObjectId, ObjectId)> {
    kiki_board(P0, copied, None)
}

/// [`kiki_copy_board`] on P0's turn with Kiki-Jiki and `copied` under `seat`'s control, and Soul
/// Warden ("Whenever another creature enters, you gain 1 life.") under `warden`'s.
fn kiki_board(
    seat: PlayerId,
    copied: &str,
    warden: Option<PlayerId>,
) -> Option<(GameRunner, ObjectId, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(seat, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let copied = scenario.add_real_card(seat, copied, Zone::Battlefield, db);
    if let Some(warden) = warden {
        scenario.add_real_card(warden, "Soul Warden", Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Mountain", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    Some((runner, kiki, copied))
}

/// Kiki-Jiki's answers: Kiki-Jiki untapped by the copy of `copied` it targets.
fn kiki_score(kiki: ObjectId, copied: ObjectId) -> impl Fn(&GameAction) -> i32 {
    move |action| match action {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        } if *id == kiki => 3,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        } if *id == copied => 2,
        GameAction::SelectModes { indices } if indices == &[0] => 2,
        GameAction::DecideOptionalEffect { accept: true } => 2,
        // Pestermite's "tap or untap": the untap branch.
        GameAction::ChooseBranch { index: 1 } => 2,
        _ => 0,
    }
}

fn kiki_activates(runner: &mut GameRunner, kiki: ObjectId, score: &dyn Fn(&GameAction) -> i32) {
    let index = ability(runner.state(), kiki, false);
    activate(runner, kiki, index);
    settle(runner, score);
}

/// One Kiki-Jiki cycle, declining an offer it meets; what the offered period's replay performs.
fn kiki_copy_cycle(
    runner: &mut GameRunner,
    kiki: ObjectId,
    copied: ObjectId,
) -> Option<Result<Vec<String>, OfferRefusal>> {
    let score = kiki_score(kiki, copied);
    kiki_activates(runner, kiki, &score);
    let performed = is_offer(runner.state()).then(|| {
        let performed = performed_for_tests(runner.state()).expect("an offered span");
        act(runner, GameAction::DeclineShortcut);
        settle(runner, &score);
        performed
    });
    assert!(
        !runner.state().objects[&kiki].tapped,
        "reach: the copy's trigger untapped Kiki-Jiki"
    );
    performed
}

/// The seat `state` hands priority to, when it waits on priority and publishes that seat.
fn handed_to(state: &GameState) -> Option<PlayerId> {
    match state.waiting_for {
        WaitingFor::Priority { player } if state.priority_player == player => Some(player),
        _ => None,
    }
}

/// CR 733.2a + CR 800.4a: a shortcut that is not taken (declined, its declaration rejected, or its
/// accepted proposal refused because its proposer conceded, CR 104.3a) hands priority back to the
/// proposer, or to the next player in turn order still in the game; an accepted take ends where
/// the active player receives priority (CR 117.3b). P1 holds priority on P0's turn with
/// Kiki-Jiki, Mirror Breaker ("Haste / {T}: Create a token that's a copy of target nonlegendary
/// creature you control, except it has haste. Sacrifice it at the beginning of the next end
/// step.") and Deceiver Exarch ("Flash (You may cast this spell any time you could cast an
/// instant.) / When this creature enters, choose one — / • Untap target permanent you control. /
/// • Tap target permanent an opponent controls.").
#[test]
fn a_shortcut_not_taken_hands_priority_back_to_its_proposer() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let p2 = PlayerId(2);
    let mut state = crate::loop_shortcut::restore_dump(&crate::loop_shortcut::gunzip_dump(
        include_bytes!("../fixtures/kilo_freed_relic_pentad_4p.json.gz"),
    ));
    let kiki = place(&mut state, P1, "Kiki-Jiki, Mirror Breaker", db);
    let exarch = place(&mut state, P1, "Deceiver Exarch", db);
    let score = kiki_score(kiki, exarch);
    let mut runner = GameRunner::from_state(state);
    let mut plain_priority = None;
    for _ in 0..40 {
        if is_offer(runner.state()) {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { player } if player == P1 => {
                plain_priority.get_or_insert_with(|| runner.state().clone());
                kiki_activates(&mut runner, kiki, &score);
            }
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
            ref other => panic!("unexpected {other:?}"),
        }
    }
    let offer = runner.state().clone();
    assert!(
        matches!(offer.waiting_for, WaitingFor::LoopShortcut { proposer, .. } if proposer == P1)
            && offer.active_player == P0,
        "reach: P1's loop is offered on P0's turn: {:?}",
        offer.waiting_for
    );
    let declare = |count| GameAction::DeclareShortcut {
        count,
        template: None,
    };
    let accept_all = |runner: &mut GameRunner| {
        let mut last_responder = None;
        while matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            last_responder = Some(runner.state().priority_player);
            act(
                runner,
                GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                },
            );
        }
        last_responder
    };

    let mut conceded = GameRunner::from_state(plain_priority.expect("P1 held priority"));
    act(&mut conceded, GameAction::Concede { player_id: P1 });
    assert_eq!(
        handed_to(conceded.state()),
        Some(p2),
        "control: a concession at plain priority"
    );

    let mut declined = GameRunner::from_state(offer.clone());
    act(&mut declined, GameAction::DeclineShortcut);

    let mut rejected = GameRunner::from_state(offer.clone());
    act(&mut rejected, declare(IterationCount::Fixed(u32::MAX)));
    assert!(
        !matches!(
            rejected.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ),
        "reach: the over-cap declaration opens no window"
    );

    let mut refused = GameRunner::from_state(offer.clone());
    act(&mut refused, declare(IterationCount::Fixed(3)));
    assert!(
        matches!(refused.state().waiting_for, WaitingFor::RespondToShortcut { player, .. } if player == p2),
        "reach: the declaration polls P2: {:?}",
        refused.state().waiting_for
    );
    act(&mut refused, GameAction::Concede { player_id: P1 });
    assert_eq!(
        accept_all(&mut refused),
        Some(P0),
        "hostile: the last polled responder holds `priority_player` at the refusal"
    );
    assert!(!engine::game::players::is_alive(refused.state(), P1));

    assert_eq!(
        [declined.state(), rejected.state(), refused.state()].map(handed_to),
        [Some(P1), Some(P1), Some(p2)],
        "decline, rejected declaration, refused proposal of a departed proposer"
    );

    let mut taken = GameRunner::from_state(offer);
    act(&mut taken, declare(IterationCount::Fixed(3)));
    accept_all(&mut taken);
    assert_eq!(
        handed_to(taken.state()),
        Some(P0),
        "control: the accepted take: {:?}",
        taken.state().waiting_for
    );
    assert!(taken.state().stack.is_empty());
}

/// CR 702.8a + CR 702.10c: Kiki-Jiki copying Deceiver Exarch ("Flash … When this creature enters,
/// choose one — • Untap target permanent you control. …") confirms, its copies' flash and haste
/// and their delayed "sacrifice it" each grown. CR 702.9b + CR 733.2a: Pestermite's copies ("Flash
/// Flying When this creature enters, you may tap or untap target permanent.") carry flying, which
/// only restricts blocks; the period declares no block and nothing reads the copies' abilities,
/// so it confirms, is offered at the engine's cap (nothing the cards spend bounds it) and taken.
#[test]
fn kiki_jiki_confirms_with_deceiver_exarch_and_with_pestermite() {
    let Some((mut runner, kiki, exarch)) = kiki_copy_board("Deceiver Exarch") else {
        return;
    };
    let performed = (0..4).find_map(|_| kiki_copy_cycle(&mut runner, kiki, exarch));
    assert!(
        matches!(&performed, Some(Ok(performed)) if crate::loop_period_performs::same_up_to_rotation(
            performed,
            &["Deceiver Exarch"]
        )),
        "{performed:?}"
    );

    let Some((mut runner, kiki, pestermite)) = kiki_copy_board("Pestermite") else {
        return;
    };
    let score = kiki_score(kiki, pestermite);
    kiki_activates(&mut runner, kiki, &score);
    kiki_activates(&mut runner, kiki, &score);
    assert!(
        is_offer(runner.state()),
        "{:?}",
        latest_verdict(runner.state())
    );
    let WaitingFor::LoopShortcut { schema, .. } = &runner.state().waiting_for else {
        unreachable!();
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(1_000));
    assert_eq!(
        performed_for_tests(runner.state()),
        Some(Ok(vec!["Pestermite".to_string()]))
    );
    let before = tokens(runner.state(), P0);
    take_to_step_end(&mut runner, 2);
    let state = runner.state();
    let minted: Vec<ObjectId> = tokens(state, P0)
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    assert_eq!(minted.len(), 2, "the take made the copies it counted");
    for id in &minted {
        let copy = &state.objects[id];
        assert!(
            !copy.tapped
                && copy.keywords.contains(&Keyword::Flying)
                && copy.keywords.contains(&Keyword::Haste),
            "{id:?}: tapped={} keywords={:?}",
            copy.tapped,
            copy.keywords
        );
    }
}

/// CR 602.2 + CR 733.2a: Phyrexian Altar recurring Gravecrawler beside Samwise Gamgee ("Whenever
/// another nontoken creature you control enters, create a Food token.") grows Foods whose "{2},
/// {T}, Sacrifice this token: You gain 3 life." the period never activates, so it is offered.
#[test]
fn an_altar_loop_growing_foods_is_offered() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Samwise Gamgee"), db);
    let offers = drive_altar_offers(&mut runner, (altar, gravecrawler), 3, |_| false);
    assert_eq!(offers.len(), 1);
    let state = runner.state();
    let foods = state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == "Food")
        .count();
    assert_eq!(foods, 1, "reach: Gravecrawler's entry made a Food");
    assert!(matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }));
}

/// CR 121.1 + CR 733.2a: Phyrexian Altar ("Sacrifice a creature: Add one mana of any color.")
/// recurring Gravecrawler beside Samwise Gamgee ("Whenever another nontoken creature you control
/// enters, create a Food token.") and Moldervine Reclamation ("Whenever a creature you control
/// dies, you gain 1 life and draw a card.") grows a Food and draws P0 a card each cycle; the cover
/// puts the draw back beside the Food, so the period is offered.
#[test]
fn an_altar_loop_growing_foods_and_drawing_passes_the_cover() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Samwise Gamgee"), db);
    place(runner.state_mut(), P0, "Moldervine Reclamation", db);
    let counts = |state: &GameState| {
        let foods = state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].name == "Food")
            .count();
        let p0 = &state.players[0];
        (foods, p0.library.len(), p0.hand.len())
    };
    for cycle in 0..3 {
        let (foods, library, hand) = counts(runner.state());
        altar_cycle(&mut runner, altar, gravecrawler);
        assert_eq!(
            counts(runner.state()),
            (foods + 1, library - 1, hand + 1),
            "reach: cycle {cycle}"
        );
    }
    drive_altar_offers(&mut runner, (altar, gravecrawler), 3, |_| false);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
}

/// CR 121.1 + CR 701.17a: beside Liliana the Repentant ("Whenever another creature or
/// planeswalker you control enters, mill two cards.") and Moldervine Reclamation ("Whenever a
/// creature you control dies, you gain 1 life and draw a card."), each cycle mills P0 two cards
/// and then draws the card under them, which the cover puts back as the top once they had left, so
/// the period is offered.
#[test]
fn a_draw_after_a_mill_passes_the_cover() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Liliana the Repentant"), db);
    let state = runner.state_mut();
    place(state, P0, "Moldervine Reclamation", db);
    let swamp = db.get_face_by_name("Swamp").expect("card in fixture");
    for _ in 0..30 {
        engine::game::deck_loading::create_object_from_card_face(state, swamp, P0);
    }
    let counts = |state: &GameState| {
        let p0 = &state.players[0];
        (p0.library.len(), p0.graveyard.len(), p0.hand.len())
    };
    for cycle in 0..3 {
        let (library, graveyard, hand) = counts(runner.state());
        altar_cycle(&mut runner, altar, gravecrawler);
        assert_eq!(
            counts(runner.state()),
            (library - 3, graveyard + 2, hand + 1),
            "reach: cycle {cycle} mills two and draws one"
        );
    }
    drive_altar_offers(&mut runner, (altar, gravecrawler), 3, |_| false);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
}

/// Kiki-Jiki copying Deceiver Exarch, three cycles after the first: three priority frames.
fn kiki_exarch_frames() -> Option<(ObjectId, [GameState; 3])> {
    let (mut runner, kiki, exarch) = kiki_copy_board("Deceiver Exarch")?;
    let mut frames = Vec::new();
    for _ in 0..4 {
        kiki_copy_cycle(&mut runner, kiki, exarch);
        frames.push(runner.state().clone());
    }
    let [_, a, b, c]: [GameState; 4] = frames.try_into().ok()?;
    Some((kiki, [a, b, c]))
}

/// CR 603.7a + CR 603.7c: the newest "sacrifice it" delayed trigger is growth only while it acts
/// on the grown copy alone through a reference to its snapshotted target; each altered form stays
/// in the compared remainder.
#[test]
fn a_delayed_trigger_is_stripped_only_while_it_acts_on_grown_objects_alone() {
    use engine::types::ability::{Effect, QuantityExpr, TargetFilter, TypedFilter};

    let Some((kiki, frames)) = kiki_exarch_frames() else {
        return;
    };
    let verdict = |frames: &[GameState; 3]| {
        certify_object_growth_frames_for_tests([&frames[0], &frames[1], &frames[2]], &[], P0)
    };
    assert!(verdict(&frames).certifies(), "{:?}", verdict(&frames));

    let effect = |json: serde_json::Value| -> Effect { serde_json::from_value(json).unwrap() };
    type Alteration = Box<dyn Fn(&mut ResolvedAbility)>;
    let alterations: Vec<(&str, Alteration)> = vec![
        (
            "references Kiki-Jiki",
            Box::new(move |a| a.targets = vec![TargetRef::Object(kiki)]),
        ),
        ("references nothing", Box::new(|a| a.targets.clear())),
        (
            "puts it onto the battlefield",
            Box::new(move |a| {
                a.effect = effect(serde_json::json!({"type": "ChangeZone",
                    "destination": "Battlefield", "target": {"type": "LastCreated"}}))
            }),
        ),
        (
            "puts it into its library",
            Box::new(move |a| {
                a.effect = effect(serde_json::json!({"type": "Bounce",
                    "destination": "Library", "target": {"type": "LastCreated"}}))
            }),
        ),
        (
            "sacrifices through a filter",
            Box::new(|a| {
                a.effect = Effect::Sacrifice {
                    target: TargetFilter::Typed(TypedFilter::creature()),
                    count: QuantityExpr::Fixed { value: 1 }.into(),
                    min_count: 0,
                }
            }),
        ),
    ];
    for (what, alter) in alterations {
        let mut altered = frames.clone();
        let newest = altered[2]
            .delayed_triggers
            .last_mut()
            .expect("reach: the latest cycle's delayed sacrifice");
        assert!(matches!(newest.ability.effect, Effect::Sacrifice { .. }));
        alter(&mut newest.ability);
        let ObjectGrowthVerdict::FodderGrowth([first, second]) = verdict(&altered) else {
            panic!("{what}: {:?}", verdict(&altered));
        };
        assert!(first.is_empty(), "{what}: {first:?}");
        assert!(
            second.contains(&FodderCoverRefusal::NonObjectRemainder),
            "{what}: {second:?}"
        );
    }
}

/// CR 705.1 + CR 733.2a: Food Chain recasting Eternal Scourge beside Mirror March ("Whenever a
/// nontoken creature you control enters, flip a coin until you lose a flip. …") draws a random
/// outcome inside the period, so the replay refuses it.
#[test]
fn a_period_that_flips_a_coin_is_refused_as_random() {
    let Some(db) = shared_card_db() else { return };
    let member = BoardCMember::C1EternalScourge;
    let Some(mut board) = food_chain_board::build(member) else {
        return;
    };
    place(board.runner.state_mut(), P0, "Mirror March", db);
    board.runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for _ in 0..2 {
        food_chain_board::exile_with_food_chain(
            &mut board.runner,
            board.food_chain,
            board.creature,
            member.mana(),
        );
        food_chain_board::cast_spell(&mut board.runner, board.creature).expect("cast from exile");
        settle(&mut board.runner, &|_| 0);
        assert_eq!(
            board.runner.state().objects[&board.creature].zone,
            Zone::Battlefield,
            "reach: Eternal Scourge resolved"
        );
    }
    let verdict = latest_verdict(board.runner.state());
    assert!(
        matches!(
            verdict,
            Err(OfferRefusal::UnpredictableOutcome {
                source: OutcomeSource::Random
            })
        ),
        "{verdict:?}"
    );
}

/// Phyrexian Altar ("Sacrifice a creature: Add one mana of any color.") beside `creature` in hand,
/// eight Swamps and Mountains, and `extra`; the creature is cast and sacrificed once for `color`.
fn altar_sacrifices_once(
    creature: &str,
    extra: Option<&str>,
    color: ManaType,
) -> Option<GameRunner> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let creature = scenario.add_real_card(P0, creature, Zone::Hand, db);
    if let Some(extra) = extra {
        scenario.add_real_card(P0, extra, Zone::Battlefield, db);
    }
    for land in ["Swamp", "Mountain"] {
        for _ in 0..8 {
            scenario.add_real_card(P0, land, Zone::Battlefield, db);
        }
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let score = |action: &GameAction| 2 * names(&[creature])(action) + chooses_color(color)(action);
    cast(&mut runner, creature, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    let index = ability(runner.state(), altar, true);
    activate(&mut runner, altar, index);
    settle(&mut runner, &score);
    Some(runner)
}

/// CR 400.7: Hundred-Battle Veteran ("You may cast this card from your graveyard. If you do, it
/// enters with a finality counter on it.") reached the graveyard when sacrificed after a cast from
/// hand; the replay casts it from the graveyard, and the same sacrifice exiles it.
#[test]
fn a_sacrifice_arriving_elsewhere_than_recorded_is_refused() {
    let Some(runner) = altar_sacrifices_once("Hundred-Battle Veteran", None, ManaType::Black)
    else {
        return;
    };
    let veteran = runner.state().players[0]
        .graveyard
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Hundred-Battle Veteran");
    assert!(
        veteran.is_some(),
        "reach: the sacrifice put it into the graveyard"
    );
    let verdict = latest_verdict(runner.state());
    assert!(
        matches!(verdict, Err(OfferRefusal::ArrivalDiverged)),
        "{verdict:?}"
    );
}

/// CR 614.6: under Rest in Peace ("If a card or token would be put into a graveyard from anywhere,
/// exile it instead.") the sacrificed Squee, the Immortal ("You may cast this card from your
/// graveyard or from exile.") arrives in exile on both sides, so the replay reaches the cover.
#[test]
fn a_replaced_sacrifice_arriving_where_recorded_is_admitted() {
    let Some(runner) =
        altar_sacrifices_once("Squee, the Immortal", Some("Rest in Peace"), ManaType::Red)
    else {
        return;
    };
    let squee_exiled = runner
        .state()
        .objects
        .values()
        .any(|o| o.name == "Squee, the Immortal" && o.zone == Zone::Exile);
    assert!(
        squee_exiled,
        "reach: Rest in Peace exiled the sacrificed Squee"
    );
    let verdict = latest_verdict(runner.state());
    assert!(
        !matches!(
            verdict,
            Err(OfferRefusal::ArrivalDiverged
                | OfferRefusal::IllegalReplayedPlay
                | OfferRefusal::UnanswerablePrompt
                | OfferRefusal::NoRecurrence
                | OfferRefusal::UnpredictableOutcome {
                    source: OutcomeSource::Random
                }
                | OfferRefusal::Fragmented { .. })
        ),
        "{verdict:?}"
    );
}

/// Basalt Monolith ("{T}: Add {C}{C}{C}. {3}: Untap this artifact.") enchanted by Power Artifact,
/// tapped and untapped `cycles` times beside Llanowar Elves, six Mountains, and five Mountains in
/// hand; with `pyromancy`, each cycle also activates Pyromancy at the Elves.
fn basalt_cycles(pyromancy: bool, cycles: usize) -> Option<GameRunner> {
    let db = shared_card_db()?;
    let mut rig = crate::loop_shortcut_mana_engine::setup(true, LoopDetectionMode::Interactive, db);
    let basalt = rig.basalt;
    let state = rig.runner.state_mut();
    let elves = place(state, P0, "Llanowar Elves", db);
    let pyromancy = pyromancy.then(|| place(state, P0, "Pyromancy", db));
    for _ in 0..6 {
        place(state, P0, "Mountain", db);
    }
    for _ in 0..5 {
        let face = db.get_face_by_name("Mountain").expect("card in fixture");
        let id = engine::game::deck_loading::create_object_from_card_face(state, face, P0);
        engine::game::zones::remove_from_zone(state, id, Zone::Library, P0);
        engine::game::zones::add_to_zone(state, id, Zone::Hand, P0);
        state.objects.get_mut(&id).expect("created").zone = Zone::Hand;
    }
    let runner = &mut rig.runner;
    let mana = ability(runner.state(), basalt, true);
    let untap = ability(runner.state(), basalt, false);
    for _ in 0..cycles {
        if is_offer(runner.state()) {
            break;
        }
        activate(runner, basalt, mana);
        settle(runner, &|_| 0);
        if let Some(pyromancy) = pyromancy {
            let index = ability(runner.state(), pyromancy, false);
            activate(runner, pyromancy, index);
            settle(runner, &names(&[elves]));
        }
        activate(runner, basalt, untap);
        settle(runner, &|_| 0);
    }
    Some(rig.runner)
}

/// CR 701.9b + CR 733.2a: a period that activates Pyromancy discards a card at random as its
/// cost, so the replay refuses it at that draw, before any cover; the same Basalt Monolith period
/// without it is offered.
#[test]
fn a_period_paying_a_random_discard_cost_is_refused_as_random() {
    let Some(plain) = basalt_cycles(false, 2) else {
        return;
    };
    assert!(
        is_offer(plain.state()),
        "reach: the plain Basalt Monolith period is offered"
    );
    let random = basalt_cycles(true, 2).expect("the fixture holds Pyromancy");
    let state = random.state();
    assert!(
        state.players[0].graveyard.len() >= 2,
        "reach: each Pyromancy activation discarded a card"
    );
    let verdicts = confirm_for_tests(state);
    assert!(
        verdicts.iter().any(|(_, verdict)| matches!(
            verdict,
            Err(OfferRefusal::UnpredictableOutcome {
                source: OutcomeSource::Random
            })
        )),
        "{verdicts:?}"
    );
    assert!(!is_offer(state), "no offer");
}

/// Declares the standing offer at `count`, and every seat asked accepts it; the events emitted.
fn take(runner: &mut GameRunner, count: u32) -> Vec<GameEvent> {
    let mut events = act_events(
        runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    );
    events.extend(accept(runner));
    events
}

/// Every seat asked accepts the standing proposal; the events emitted.
fn accept(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    while matches!(
        runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ) {
        events.extend(act_events(
            runner,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        ));
    }
    events
}

/// [`take`], then the passes to the step end.
fn take_to_step_end(runner: &mut GameRunner, count: u32) {
    take(runner, count);
    pass_to_step_end(runner);
}

/// Every seat passes until the step ends or something other than priority is asked.
fn pass_to_step_end(runner: &mut GameRunner) {
    let phase = runner.state().phase;
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && runner.state().phase == phase
    {
        act(runner, GameAction::PassPriority);
    }
}

fn marks_tokens(state: &GameState, seat: PlayerId) -> bool {
    state
        .unbounded_resources
        .get(&seat)
        .is_some_and(|axes| axes.contains(&ResourceAxis::TokensCreated))
}

fn marks_mana(state: &GameState) -> bool {
    state.unbounded_resources.get(&P0).is_some_and(|axes| {
        axes.iter()
            .any(|axis| matches!(axis, ResourceAxis::Mana(..)))
    })
}

/// CR 106.6 + CR 733.2c: Food Chain's mana may be spent only to cast creature spells, so a take of
/// the Food Chain + Eternal Scourge period performs its cycles and leaves that restricted mana; it
/// shows the ∞ badge as Basalt Monolith's unrestricted period does (CR 733.2a).
#[test]
fn a_take_whose_period_adds_restricted_mana_performs_it() {
    let Some(mut board) = board_c_offered(BoardCMember::C1EternalScourge) else {
        return;
    };
    assert!(
        is_offer(board.runner.state()),
        "reach: the Food Chain period is offered"
    );
    let pool = |state: &GameState, restricted: bool| {
        state.players[0]
            .mana_pool
            .units()
            .filter(|unit| unit.restrictions.is_empty() != restricted)
            .count()
    };
    let before = pool(board.runner.state(), true);
    take(&mut board.runner, 3);
    let state = board.runner.state();
    assert!(
        pool(state, true) >= before + 3,
        "each performed cycle nets one restricted mana: {before} -> {}",
        pool(state, true)
    );
    assert_eq!(pool(state, false), 0, "no unrestricted mana is added");
    assert!(marks_mana(state), "the restricted period shows the ∞ badge");

    let mut basalt = basalt_cycles(false, 2).expect("the fixture holds Basalt Monolith");
    assert!(
        is_offer(basalt.state()),
        "reach: the Basalt Monolith period is offered"
    );
    take(&mut basalt, 3);
    assert!(
        marks_mana(basalt.state()),
        "the unrestricted period takes the ∞ mark"
    );
}

/// Board C driven until its period is offered, at most three cycles.
pub(crate) fn board_c_offered(member: BoardCMember) -> Option<food_chain_board::FoodChainBoard> {
    let mut board = food_chain_board::build(member)?;
    board.runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for _ in 0..3 {
        if is_offer(board.runner.state()) {
            break;
        }
        food_chain_board::exile_with_food_chain(
            &mut board.runner,
            board.food_chain,
            board.creature,
            member.mana(),
        );
        food_chain_board::cast_spell(&mut board.runner, board.creature).expect("cast from exile");
        settle(&mut board.runner, &|_| 0);
    }
    Some(board)
}

fn performance(state: &GameState) -> Option<PeriodPerformance> {
    match &state.waiting_for {
        WaitingFor::LoopShortcut { period, .. } => period.performance(),
        _ => None,
    }
}

fn incarnations(state: &GameState, ids: &[ObjectId]) -> u64 {
    ids.iter().map(|id| state.objects[id].incarnation).sum()
}

/// CR 733.2a + CR 733.2c: each Board C member is offered on the recorded road, and a take of it
/// moves the creature through exile and back once per cycle (CR 400.7).
#[test]
fn board_c_members_are_offered_on_the_recorded_road_and_taken() {
    for member in [
        BoardCMember::C1EternalScourge,
        BoardCMember::C2SqueeTheImmortal,
    ] {
        let Some(mut board) = board_c_offered(member) else {
            return;
        };
        assert!(
            matches!(
                board.runner.state().waiting_for,
                WaitingFor::LoopShortcut { .. }
            ),
            "{member:?}"
        );
        let before = incarnations(board.runner.state(), &[board.creature]);
        take(&mut board.runner, 3);
        let state = board.runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{member:?}: {}",
            state.waiting_for.variant_name()
        );
        let after = incarnations(state, &[board.creature]);
        assert!(
            after > before,
            "{member:?}: the take moved the creature ({before} -> {after})"
        );
    }
}

/// Board C's take: its per-cycle history work and pool walk do not grow with its count.
#[test]
fn board_c_take_work_is_flat_per_cycle() {
    use crate::loop_shortcut::{
        assert_take_history_work_is_flat, assert_take_pool_walk_is_flat, TakeHistoryVector,
    };

    let metered = |n: u32| {
        let mut board =
            board_c_offered(BoardCMember::C1EternalScourge).expect("the fixture holds Board C");
        assert!(is_offer(board.runner.state()), "reach: Board C is offered");
        engine::game::perf_counters::reset();
        take(&mut board.runner, n);
        board.runner.state().clone()
    };
    assert_take_history_work_is_flat(
        32,
        &[
            TakeHistoryVector::JournalEntries,
            TakeHistoryVector::ProducedMana,
            TakeHistoryVector::SpentMana,
            TakeHistoryVector::BattlefieldEntries,
        ],
        &[],
        metered,
    );
    assert_take_pool_walk_is_flat(32, metered);
}

fn tokens(state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token && state.objects[id].controller == controller)
        .collect()
}

/// Passes to the next turn, declaring no attackers and ordering triggers as they are listed.
fn pass_to_next_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            _ if runner.state().turn_number != turn => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt {}", other.variant_name()),
        };
        act(runner, action);
    }
    panic!("the turn did not end");
}

/// CR 733.2a + CR 733.2c: Kiki-Jiki's first span refuses at its target prompt; the window after the
/// second activation offers the period on the recorded road, and the take makes what its cycles
/// would: each copy untapped with haste under its own "Sacrifice it at the beginning of the next
/// end step", its enters trigger already resolved, and none left after that step.
#[test]
fn kiki_jiki_is_refused_at_its_first_span_then_offered_and_taken() {
    let Some((mut runner, kiki, exarch)) = kiki_copy_board("Deceiver Exarch") else {
        return;
    };
    let score = kiki_score(kiki, exarch);
    kiki_activates(&mut runner, kiki, &score);
    assert!(!is_offer(runner.state()), "the first span is not offered");
    assert_eq!(
        latest_verdict(runner.state()),
        Err(OfferRefusal::UnanswerablePrompt)
    );
    kiki_activates(&mut runner, kiki, &score);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
    let before = tokens(runner.state(), P0);
    take_to_step_end(&mut runner, 2);
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "no copy's enters trigger is owed once the step has ended: {}",
        state.waiting_for.variant_name()
    );
    let minted: Vec<ObjectId> = tokens(state, P0)
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    assert_eq!(minted.len(), 2, "the take made the copies it counted");
    for id in &minted {
        let copy = &state.objects[id];
        assert!(
            !copy.tapped && copy.keywords.contains(&Keyword::Haste),
            "{id:?}: tapped={} keywords={:?}",
            copy.tapped,
            copy.keywords
        );
        assert!(
            state.delayed_triggers.iter().any(|trigger| {
                trigger.condition == DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
                    && matches!(trigger.ability.effect, Effect::Sacrifice { .. })
                    && trigger.ability.targets == [TargetRef::Object(*id)]
            }),
            "{id:?} has no delayed sacrifice: {:?}",
            state.delayed_triggers
        );
    }
    pass_to_next_turn(&mut runner);
    assert_eq!(
        tokens(runner.state(), P0),
        Vec::<ObjectId>::new(),
        "no copy outlives the end step"
    );
}

/// CR 733.2a: a delivered take of Sprout Swarm's period shows its Tokens axis as ∞.
#[test]
fn a_take_of_a_period_growing_bare_tokens_stands_on_the_mark() {
    let Some((mut runner, sprout, _, _)) = sprout_swarm_board() else {
        return;
    };
    for _ in 0..3 {
        runner.cast(sprout).accept_optional().commit();
        settle(&mut runner, &|_| 0);
    }
    assert!(is_offer(runner.state()), "reach: the recast is offered");
    take(&mut runner, 3);
    let marked = runner.state().unbounded_resources.get(&P0);
    assert!(
        marked.is_some_and(|axes| axes.contains(&ResourceAxis::TokensCreated)),
        "{marked:?}"
    );
}

/// CR 733.2c + CR 111.2: Forbidden Orchard ("Whenever you tap this land for mana, target opponent
/// creates a 1/1 colorless Spirit creature token.") untapped by Voyaging Satyr ("{T}: Untap target
/// land.") under Freed from the Real ("{U}: Untap enchanted creature.") grows Spirits its opponent
/// controls, so the take performs the period: the opponent gets each Spirit, and nothing is marked
/// or minted for the player who looped.
#[test]
fn a_take_of_a_period_growing_an_opponents_tokens_gives_them_to_that_opponent() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let orchard = scenario.add_real_card(P0, "Forbidden Orchard", Zone::Battlefield, db);
    let satyr = scenario.add_real_card(P0, "Voyaging Satyr", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let freed = place(runner.state_mut(), P0, "Freed from the Real", db);
    attach_to(runner.state_mut(), freed, satyr);
    let untaps = runner.state().objects[&freed]
        .abilities
        .iter()
        .rposition(|ability| ability.kind == AbilityKind::Activated)
        .expect("Freed from the Real's untap ability");
    let score = |action: &GameAction| match action {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        } if *id == orchard => 3,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        } => 3,
        other => chooses_color(ManaType::Blue)(other),
    };
    for cycle in 0.. {
        assert!(cycle < 4, "no offer in four cycles");
        let (taps, untaps_land) = (
            ability(runner.state(), orchard, true),
            ability(runner.state(), satyr, false),
        );
        for (source, index) in [(orchard, taps), (satyr, untaps_land), (freed, untaps)] {
            if !is_offer(runner.state()) {
                activate(&mut runner, source, index);
                settle(&mut runner, &score);
            }
        }
        if is_offer(runner.state()) {
            break;
        }
    }
    let spirits = tokens(runner.state(), P1).len();
    assert!(spirits > 0, "reach: the period made the opponent a Spirit");
    let certificate = offered_parts(&runner).2;
    assert!(
        !certificate.unbounded.contains(&ResourceAxis::TokensCreated),
        "{:?}",
        certificate.unbounded
    );
    take(&mut runner, 3);
    assert!(!marks_tokens(runner.state(), P0), "at the take");
    pass_to_step_end(&mut runner);
    let state = runner.state();
    assert!(!marks_tokens(state, P0), "at the step end");
    assert_eq!(tokens(state, P1).len(), spirits + 3);
    assert_eq!(tokens(state, P0), Vec::<ObjectId>::new());
}

/// CR 733.2c + CR 111.2: Dragonlair Spider ("Whenever an opponent casts a spell, create a 1/1 green
/// Insect creature token.") makes its controller an Insect each time the Altar + Gravecrawler
/// period recasts, so the take performs the period and the Spider's controller gets each Insect.
#[test]
fn a_take_of_a_period_feeding_an_opponents_token_trigger_gives_them_its_tokens() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    place(runner.state_mut(), P1, "Dragonlair Spider", db);
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for cycle in 0.. {
        assert!(cycle < 4, "no offer in four cycles");
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    let insects = tokens(runner.state(), P1).len();
    assert!(insects > 0, "reach: the period made the opponent an Insect");
    take(&mut runner, 3);
    assert!(!marks_tokens(runner.state(), P0), "at the take");
    pass_to_step_end(&mut runner);
    let state = runner.state();
    assert!(!marks_tokens(state, P0), "at the step end");
    assert_eq!(tokens(state, P1).len(), insects + 3);
    assert_eq!(tokens(state, P0), Vec::<ObjectId>::new());
}

/// The Altar + Gravecrawler board with `payoffs` under P0, driven to its offer.
fn altar_payoffs_offered(payoffs: &[&str]) -> Option<GameRunner> {
    altar_payoffs_offered_at(payoffs, None)
}

/// [`altar_payoffs_offered`] with P0 set to `life` before the warm-up, when given.
fn altar_payoffs_offered_at(payoffs: &[&str], life: Option<i32>) -> Option<GameRunner> {
    altar_payoffs_offered_after(payoffs, |state| {
        if let Some(life) = life {
            state.players[0].life = life;
        }
    })
}

/// [`altar_payoffs_offered`] with `prepare` run on the board before the warm-up.
fn altar_payoffs_offered_after(
    payoffs: &[&str],
    prepare: impl FnOnce(&mut GameState),
) -> Option<GameRunner> {
    let db = shared_card_db()?;
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    for payoff in payoffs {
        place(runner.state_mut(), P0, payoff, db);
    }
    prepare(runner.state_mut());
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for cycle in 0.. {
        assert!(cycle < 4, "{payoffs:?}: no offer in four cycles");
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    Some(runner)
}

/// CR 733.2c: Aetherflux Reservoir ("Whenever you cast a spell, you gain 1 life for each spell
/// you've cast this turn.") observes the Altar + Gravecrawler + Genesis Chamber period's casts, so
/// its take performs the cycles where it is accepted: each Gravecrawler cast makes its Myr and
/// gains its life then.
#[test]
fn a_take_whose_collapse_would_replay_performs_its_cycles_at_the_take() {
    let Some(mut runner) = altar_payoffs_offered(&["Genesis Chamber", "Aetherflux Reservoir"])
    else {
        return;
    };
    let state = runner.state();
    let (phase, myr, life) = (state.phase, tokens(state, P0).len(), state.players[0].life);
    let cast = state.spells_cast_this_turn_by_player[&P0].len() as i32;
    take(&mut runner, 3);
    let state = runner.state();
    assert_eq!(
        state.phase, phase,
        "reach: the take ends in the step it began"
    );
    assert_eq!(tokens(state, P0).len(), myr + 3, "the take makes its Myr");
    assert_eq!(
        state.players[0].life,
        life + (cast + 1) + (cast + 2) + (cast + 3),
        "each cast gains its life at the take"
    );
    pass_to_step_end(&mut runner);
    let state = runner.state();
    assert_ne!(state.phase, phase, "reach: the step ended");
    assert!(
        !matches!(state.waiting_for, WaitingFor::PayAmountChoice { .. }),
        "no collapse is named at the step end"
    );
    assert_eq!(tokens(state, P0).len(), myr + 3);
}

/// CR 733.2a: P1's Kiki-Jiki period on P0's turn is offered to P1, at P1's own priority, and never
/// to P0, who makes none of its plays; P1's decline returns to priority, and P1's take makes P1's
/// copies and marks nothing for P0. P0's Soul Warden triggering inside the period changes none of
/// it.
#[test]
fn a_period_is_offered_only_to_the_seat_that_made_its_plays() {
    for warden in [None, Some(P0)] {
        let Some((mut runner, kiki, exarch)) = kiki_board(P1, "Deceiver Exarch", warden) else {
            return;
        };
        let score = kiki_score(kiki, exarch);
        for activation in 0.. {
            if is_offer(runner.state()) {
                break;
            }
            assert!(activation < 4, "{warden:?}: no offer in four activations");
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
                "{warden:?}: {}",
                runner.state().waiting_for.variant_name()
            );
            act(&mut runner, GameAction::PassPriority);
            if is_offer(runner.state()) {
                break;
            }
            kiki_activates(&mut runner, kiki, &score);
        }
        let WaitingFor::LoopShortcut { proposer, .. } = runner.state().waiting_for else {
            unreachable!("the drive ends on an offer");
        };
        assert_eq!(proposer, P1, "{warden:?}");

        let mut declined = runner.state().clone();
        engine::game::engine::apply(&mut declined, P1, GameAction::DeclineShortcut)
            .expect("the proposer declines");
        assert!(
            matches!(declined.waiting_for, WaitingFor::Priority { .. }),
            "{warden:?}: {}",
            declined.waiting_for.variant_name()
        );

        let before = tokens(runner.state(), P1).len();
        take(&mut runner, 3);
        let state = runner.state();
        assert_eq!(tokens(state, P1).len(), before + 3, "{warden:?}");
        assert_eq!(tokens(state, P0), Vec::<ObjectId>::new(), "{warden:?}");
        assert_eq!(state.unbounded_resources.get(&P0), None, "{warden:?}");
    }
}

/// Grand Architect ("{U}: Target artifact creature becomes blue until end of turn. Tap an untapped
/// blue creature you control: Add {C}{C}. …") and Pili-Pala ("{2}, {Q}: Add one mana of any
/// color."), with Pili-Pala recolored first when `blue`, cycled until an offer; whether one came.
pub(crate) fn grand_architect_pili_pala(
    db: &engine::database::card_db::CardDatabase,
    blue: bool,
) -> (GameRunner, ObjectId, bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let architect = scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
    let pili = scenario.add_real_card(P0, "Pili-Pala", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let prefer_pili =
        |action: &GameAction| 2 * names(&[pili])(action) + chooses_color(ManaType::Blue)(action);
    if blue {
        let recolor = ability(runner.state(), architect, false);
        activate(&mut runner, architect, recolor);
        settle(&mut runner, &prefer_pili);
    }
    let (tap_blue, untap) = (
        ability(runner.state(), architect, true),
        ability(runner.state(), pili, true),
    );
    for _ in 0..3 {
        activate(&mut runner, architect, tap_blue);
        settle(&mut runner, &prefer_pili);
        if is_offer(runner.state()) {
            return (runner, pili, true);
        }
        let untapped = runner.act(GameAction::ActivateAbility {
            source_id: pili,
            ability_index: untap,
            payment_mode: CastPaymentMode::Auto,
        });
        if untapped.is_err() {
            break;
        }
        settle(&mut runner, &prefer_pili);
    }
    (runner, pili, false)
}

/// Before the recolor Pili-Pala cannot be tapped for {C}{C}, so there is no cycle and no offer;
/// once it is blue, the window after the second tap offers the two-play period on the recorded
/// road, and the take adds the mana its cycles net.
#[test]
fn grand_architect_pili_pala_is_offered_only_once_pili_pala_is_blue() {
    let Some(db) = shared_card_db() else { return };
    let (runner, pili, offered) = grand_architect_pili_pala(db, false);
    assert!(!offered, "no offer before the recolor");
    assert!(
        !runner.state().objects[&pili].tapped,
        "Pili-Pala was never tapped"
    );

    let (mut runner, _, offered) = grand_architect_pili_pala(db, true);
    assert!(offered, "reach: the recolored board offers");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
    let pool = |state: &GameState| state.players[0].mana_pool.units().count();
    let before = pool(runner.state());
    take(&mut runner, 3);
    assert!(
        pool(runner.state()) > before,
        "the take added the cycles' mana ({before} -> {})",
        pool(runner.state())
    );
}

/// CR 733.1b: on Food Chain + Eternal Scourge + Misthollow Griffin, the first window's span begins
/// at Food Chain's activation inside the Griffin's payment, which a replay from the priority frame
/// never makes, so the step ends first; the next cycle's window offers on the recorded road, and
/// the take moves the creatures through exile.
#[test]
fn griffin_board_is_refused_at_its_first_window_and_offered_at_the_next() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let food_chain = scenario.add_real_card(P0, "Food Chain", Zone::Battlefield, db);
    let scourge = scenario.add_real_card(P0, "Eternal Scourge", Zone::Battlefield, db);
    let griffin = scenario.add_real_card(P0, "Misthollow Griffin", Zone::Exile, db);
    for seat in [P0, P1, PlayerId(2), PlayerId(3)] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let cast_paying_with_food_chain =
        |runner: &mut GameRunner, creature: ObjectId, other: ObjectId| {
            cast(runner, creature, vec![], CastPaymentMode::Manual);
            activate(runner, food_chain, 0);
            act(runner, GameAction::SelectCards { cards: vec![other] });
            act(
                runner,
                GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Blue),
                    count: 1,
                },
            );
            act(runner, GameAction::PassPriority);
            settle(runner, &|_| 0);
        };
    cast_paying_with_food_chain(&mut runner, griffin, scourge);
    assert!(!is_offer(runner.state()));
    assert_eq!(
        latest_verdict(runner.state()),
        Err(OfferRefusal::NoRecurrence)
    );
    cast_paying_with_food_chain(&mut runner, scourge, griffin);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
    let before = incarnations(runner.state(), &[griffin, scourge]);
    take(&mut runner, 2);
    let after = incarnations(runner.state(), &[griffin, scourge]);
    assert!(
        after > before,
        "the take moved the creatures ({before} -> {after})"
    );
}

/// CR 733.1b: Phyrexian Altar recurring Gravecrawler with no payoff moves nothing toward anyone,
/// so the period has no axis.
#[test]
fn an_altar_gravecrawler_period_without_a_payoff_has_no_axis() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for cycle in 0..3 {
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        assert!(!is_offer(runner.state()), "cycle {cycle}");
    }
    assert_eq!(latest_verdict(runner.state()), Err(OfferRefusal::NoAxis));
}

/// The Altar + Gravecrawler period's next cycle, its offers declined.
fn altar_cycle(runner: &mut GameRunner, altar: ObjectId, gravecrawler: ObjectId) {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for activates in [false, true] {
        if activates {
            let index = ability(runner.state(), altar, true);
            activate(runner, altar, index);
        } else {
            cast(runner, gravecrawler, vec![], CastPaymentMode::Auto);
        }
        settle(runner, &score);
        while is_offer(runner.state()) {
            act(runner, GameAction::DeclineShortcut);
            settle(runner, &score);
        }
    }
}

/// CR 121.4 + CR 701.17b + CR 733.2a: beside Altar of the Brood ("Whenever another permanent you
/// control enters, each opponent mills a card."), Moldervine Reclamation ("Whenever a creature you
/// control dies, you gain 1 life and draw a card.") draws P0 a card a cycle while P1 mills one.
/// P0's draws count the period; P1's shorter library caps nothing, since milling loses no game.
#[test]
fn a_moldervine_altar_of_the_brood_period_is_counted_to_the_casters_library() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Altar of the Brood"), db);
    let state = runner.state_mut();
    place(state, P0, "Moldervine Reclamation", db);
    let cut: Vec<ObjectId> = state.players[1].library.iter().skip(3).copied().collect();
    for id in cut {
        remove_from_zone(state, id, Zone::Library, P1);
        state.objects.remove(&id);
    }
    drive_altar_offers(&mut runner, (altar, gravecrawler), 1, |_| false);
    let state = runner.state();
    assert_eq!(
        [0, 1].map(|seat| state.players[seat].library.len()),
        [9, 2],
        "reach: the offer's libraries"
    );
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("an offer");
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(9));
    assert_eq!(schema.deliverable_capacity, 9);
    let after = taken(state, 9);
    assert_eq!(
        [0, 1].map(|seat| after.players[seat].library.len()),
        [0, 0],
        "the take draws P0's whole library"
    );
    assert!(after.game_end.is_none() && eliminated(&after).is_empty());
}

/// CR 121.1 + CR 704.5b + CR 733.2a: the same period with one card left in P0's library at the
/// offer draws it once, so one repetition is offered, and taking it leaves P0 in the game.
#[test]
fn a_moldervine_altar_of_the_brood_period_with_one_card_left_is_offered_one_repetition() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Altar of the Brood"), db);
    let state = runner.state_mut();
    place(state, P0, "Moldervine Reclamation", db);
    for (seat, keep) in [(P0, state.players[0].library.len() - 8), (P1, 3)] {
        let cut: Vec<ObjectId> = state.players[seat.0 as usize]
            .library
            .iter()
            .skip(keep)
            .copied()
            .collect();
        for id in cut {
            remove_from_zone(state, id, Zone::Library, seat);
            state.objects.remove(&id);
        }
    }
    drive_altar_offers(&mut runner, (altar, gravecrawler), 1, |_| false);
    let state = runner.state();
    assert_eq!(
        [0, 1].map(|seat| state.players[seat].library.len()),
        [1, 2],
        "reach: the offer's libraries"
    );
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("an offer");
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(1));
    let after = taken(state, 1);
    assert_eq!(after.players[0].library.len(), 0);
    assert!(after.game_end.is_none() && eliminated(&after).is_empty());
}

/// CR 733.1b: once both rotations of the Altar + Gravecrawler period are named, each later cycle
/// asks and drives the same number of spans, every span a window names being confirmed afresh.
#[test]
fn an_altar_gravecrawler_meter_is_flat_once_both_rotations_are_named() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    let mut per_cycle = Vec::new();
    for _ in 0..6 {
        let before = play_trace_counters();
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        let run = play_trace_counters().since(before);
        per_cycle.push((run.confirm_asks, run.confirm_drives));
    }
    let rotations = play_trace_view(runner.state())
        .expect("a trace")
        .named
        .iter()
        .filter(|span| span.cause == NamingCause::Repeat)
        .count();
    assert!(rotations >= 2, "reach: both rotations are named");
    assert!(per_cycle[0].1 > 0, "reach: the first span is driven");
    assert_eq!(per_cycle[2..], [(1, 1); 4], "{per_cycle:?}");
}

/// CR 733.2a: Aetherflux Reservoir ("Whenever you cast a spell, you gain 1 life for each spell
/// you've cast this turn.") against two Eidolon of the Great Revel ("Whenever a player casts a
/// spell with mana value 3 or less, Eidolon of the Great Revel deals 2 damage to that player.")
/// costs the Altar + Gravecrawler period life until the turn's fifth cast, so the period refused
/// for want of an axis is offered by the third cycle.
#[test]
fn a_period_refused_for_no_axis_is_offered_once_it_nets_life() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    for card in ["Swamp", "Aetherflux Reservoir"] {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    for _ in 0..2 {
        scenario.add_real_card(P1, "Eidolon of the Great Revel", Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    let mut refused_for_no_axis = false;
    for _ in 0..3 {
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        refused_for_no_axis |= latest_verdict(runner.state()) == Err(OfferRefusal::NoAxis);
    }
    assert!(
        refused_for_no_axis,
        "reach: the period was refused while it cost life"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
}

/// Cycles the Altar + Gravecrawler period at most `cycles` times, declining each offer `declines`
/// holds for, to the first offer it does not; each offer's P1 library size and certificate.
fn drive_altar_offers(
    runner: &mut GameRunner,
    (altar, gravecrawler): (ObjectId, ObjectId),
    cycles: usize,
    declines: impl Fn(&GameState) -> bool,
) -> Vec<(usize, LoopCertificate)> {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    let mut offers = Vec::new();
    for _ in 0..cycles {
        for activates in [false, true] {
            if activates {
                let index = ability(runner.state(), altar, true);
                activate(runner, altar, index);
            } else {
                cast(runner, gravecrawler, vec![], CastPaymentMode::Auto);
            }
            settle(runner, &score);
            while let WaitingFor::LoopShortcut { certificate, .. } = &runner.state().waiting_for {
                offers.push((runner.state().players[1].library.len(), certificate.clone()));
                if !declines(runner.state()) {
                    return offers;
                }
                act(runner, GameAction::DeclineShortcut);
                settle(runner, &score);
            }
        }
    }
    let verdict = confirm_for_tests(runner.state())
        .pop()
        .map(|(_, verdict)| verdict);
    panic!("no standing offer in {cycles} cycles; declined {offers:?}; latest verdict {verdict:?}");
}

/// CR 701.17b + CR 733.2a: Altar of the Brood ("Whenever another permanent you control enters,
/// each opponent mills a card.") makes the Altar + Gravecrawler period mill P1 a card a cycle; it
/// is offered as an advantage on P1's library, and a take performs its cycles.
#[test]
fn an_altar_of_the_brood_period_is_offered_and_taken() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Altar of the Brood"), db);
    let offers = drive_altar_offers(&mut runner, (altar, gravecrawler), 3, |_| false);
    let (library, certificate) = offers.last().expect("an offer");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::LibraryDelta(P1), ResourceAxis::Casts]
    );
    assert_eq!(certificate.win_kind, Some(WinKind::Advantage));
    take(&mut runner, 2);
    let state = runner.state();
    assert_eq!(state.players[1].library.len(), library - 2);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "{}",
        state.waiting_for.variant_name()
    );
}

/// Phyrexian Altar and Gravecrawler beside Altar of the Brood and Soul Warden ("Whenever another
/// creature enters, you gain 1 life."), with three cards in P1's library.
fn soul_warden_mill_board(db: &CardDatabase) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    for payoff in ["Swamp", "Altar of the Brood", "Soul Warden"] {
        scenario.add_real_card(P0, payoff, Zone::Battlefield, db);
    }
    for (seat, cards) in [(P0, 10), (P1, 3)] {
        for _ in 0..cards {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    (runner, altar, gravecrawler)
}

/// CR 701.17b + CR 733.2a: the Soul Warden board's period is offered while Altar of the Brood
/// still has P1's cards to mill, and once each offer is declined and the library is empty, Soul
/// Warden's life alone makes it worth repeating, so the same plays are offered again.
#[test]
fn an_altar_gravecrawler_period_is_offered_once_the_milled_library_is_empty() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = soul_warden_mill_board(db);
    let offers = drive_altar_offers(&mut runner, (altar, gravecrawler), 8, |state| {
        !state.players[1].library.is_empty()
    });
    let (first_library, first) = &offers[0];
    assert!(*first_library > 0, "{offers:?}");
    assert_eq!(
        first.unbounded,
        [
            ResourceAxis::Life(P0),
            ResourceAxis::LibraryDelta(P1),
            ResourceAxis::Casts
        ]
    );
    let (library, last) = offers.last().expect("an offer");
    assert_eq!(*library, 0);
    assert_eq!(
        last.unbounded,
        [ResourceAxis::Life(P0), ResourceAxis::Casts]
    );
    assert_eq!(last.win_kind, Some(WinKind::Advantage));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
}

/// CR 701.17b + CR 733.2c: on the Soul Warden board, a take of the offer made at P1's last card
/// performs its cycles, milling that card and gaining P0 its life, and shows P0's life as ∞
/// (CR 733.2a).
#[test]
fn a_take_whose_period_mills_the_last_card_performs_it() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = soul_warden_mill_board(db);
    let offers = drive_altar_offers(&mut runner, (altar, gravecrawler), 8, |state| {
        state.players[1].library.len() > 1
    });
    assert!(
        offers[0]
            .1
            .unbounded
            .contains(&ResourceAxis::LibraryDelta(P1)),
        "reach: {offers:?}"
    );
    let (library, certificate) = offers.last().expect("an offer");
    assert_eq!(*library, 1, "reach");
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::Life(P0), ResourceAxis::Casts]
    );
    let state = runner.state();
    let (graveyard, life) = (state.players[1].graveyard.len(), state.players[0].life);
    take(&mut runner, 2);
    let state = runner.state();
    assert_eq!(state.players[1].library.len(), 0);
    assert_eq!(state.players[1].graveyard.len(), graveyard + 1);
    assert_eq!(state.players[0].life, life + 2);
    assert!(state
        .unbounded_resources
        .get(&P0)
        .is_some_and(|axes| axes.contains(&ResourceAxis::Life(P0))));
}

/// CR 701.17b + CR 603.6a: with Genesis Chamber ("Whenever a nontoken creature enters, if this
/// artifact is untapped, that creature's controller creates a 1/1 colorless Myr artifact creature
/// token.") beside Altar of the Brood, each Gravecrawler entry and each Myr entry mills P1 a card,
/// so a take of the offer made at P1's last two cards performs its cycle and shows the Tokens badge
/// (CR 733.2a).
#[test]
fn a_take_whose_minting_period_mills_the_last_cards_performs_them() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Altar of the Brood"), db);
    place(runner.state_mut(), P0, "Genesis Chamber", db);
    let offers = drive_altar_offers(&mut runner, (altar, gravecrawler), 8, |state| {
        state.players[1].library.len() > 2
    });
    assert!(
        offers[0]
            .1
            .unbounded
            .contains(&ResourceAxis::LibraryDelta(P1)),
        "reach: {offers:?}"
    );
    let (library, certificate) = offers.last().expect("an offer");
    assert_eq!(*library, 2, "reach");
    assert!(certificate.unbounded.contains(&ResourceAxis::TokensCreated));
    assert!(!certificate
        .unbounded
        .contains(&ResourceAxis::LibraryDelta(P1)));
    let state = runner.state();
    let (graveyard, myr) = (state.players[1].graveyard.len(), tokens(state, P0).len());
    take(&mut runner, 1);
    let state = runner.state();
    assert_eq!(state.players[1].library.len(), 0);
    assert_eq!(state.players[1].graveyard.len(), graveyard + 2);
    assert_eq!(tokens(state, P0).len(), myr + 1);
    assert!(marks_tokens(state, P0));
}

/// CR 733.3: two seats each tapping and untapping their own Basalt Monolith under Power Artifact
/// ("Enchanted artifact's activated abilities cost {2} less to activate. …") name a span holding
/// both seats' plays, which is refused before any replay; nothing is offered.
#[test]
fn a_span_holding_two_seats_plays_is_refused_as_fragmented_without_a_drive() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let monoliths =
        [P0, P1].map(|seat| scenario.add_real_card(seat, "Basalt Monolith", Zone::Battlefield, db));
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Wastes", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for (seat, monolith) in [P0, P1].into_iter().zip(monoliths) {
        let power = place(runner.state_mut(), seat, "Power Artifact", db);
        attach_to(runner.state_mut(), power, monolith);
    }
    let indices = monoliths.map(|monolith| {
        (
            ability(runner.state(), monolith, true),
            ability(runner.state(), monolith, false),
        )
    });
    let mut fragmented = None;
    for _ in 0..3 {
        for ((seat, monolith), (mana, untap)) in [P0, P1].into_iter().zip(monoliths).zip(indices) {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == seat)
            );
            activate(&mut runner, monolith, mana);
            let before = play_trace_counters();
            activate(&mut runner, monolith, untap);
            let run = play_trace_counters().since(before);
            let last = play_trace_view(runner.state()).and_then(|view| view.named.last().copied());
            if let (Some(span), true, true) = (last, seat == P1, fragmented.is_none()) {
                let verdict = confirm_for_tests(runner.state())
                    .into_iter()
                    .find(|(named, _)| *named == span)
                    .map(|(_, verdict)| verdict);
                fragmented = Some((run.confirm_asks, run.confirm_drives, verdict));
            }
            act(&mut runner, GameAction::PassPriority);
        }
        settle(&mut runner, &|_| 0);
        assert!(!is_offer(runner.state()));
    }
    let view = play_trace_view(runner.state()).expect("a trace");
    assert!(
        view.named
            .iter()
            .any(|span| span.cause == NamingCause::Repeat),
        "reach: repeats name spans"
    );
    assert_eq!(
        fragmented,
        Some((
            1,
            0,
            Some(Err(OfferRefusal::Fragmented {
                seats: vec![P0, P1]
            }))
        ))
    );
}

/// Presence of Gond on Grizzly Bears with Intruder Alarm and Llanowar Elves; `extra` is a card in
/// P0's hand, or a Forest on the battlefield.
fn gond_board(
    db: &engine::database::card_db::CardDatabase,
    extra: Option<&str>,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Intruder Alarm", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let extra = extra.map(|name| {
        let zone = if name == "Forest" {
            Zone::Battlefield
        } else {
            Zone::Hand
        };
        scenario.add_real_card(P0, name, zone, db)
    });
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let gond = place(runner.state_mut(), P0, "Presence of Gond", db);
    attach_to(runner.state_mut(), gond, bears);
    (runner, bears, elves, extra)
}

/// One Gond cycle: Llanowar Elves taps for {G}, `between` runs, the Bears make an Elf, and the
/// stack settles. The meter's asks at the Bears' window.
fn gond_cycle(
    runner: &mut GameRunner,
    bears: ObjectId,
    elves: ObjectId,
    between: impl FnOnce(&mut GameRunner),
) -> u64 {
    let green = chooses_color(ManaType::Green);
    let tap = ability(runner.state(), elves, true);
    activate(runner, elves, tap);
    settle(runner, &green);
    between(runner);
    let before = play_trace_counters();
    let make = ability(runner.state(), bears, false);
    activate(runner, bears, make);
    settle(runner, &green);
    play_trace_counters().since(before).confirm_asks
}

/// CR 733.2a + CR 117.3c: the Gond board's first span, Llanowar Elves' tap and Mobilize ("Untap
/// all creatures you control."), is refused, and the retry offers the Bears' span at the same
/// window after two asks; without Mobilize the first span offers and nothing is retried.
#[test]
fn the_gond_board_offers_the_bears_span_after_refusing_the_first() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bears, elves, mobilize) = gond_board(db, Some("Mobilize"));
    let mobilize = mobilize.expect("Mobilize");
    let asks = gond_cycle(&mut runner, bears, elves, |runner| {
        cast(runner, mobilize, vec![], CastPaymentMode::Auto);
        settle(runner, &|_| 0);
    });
    let view = play_trace_view(runner.state()).expect("a trace");
    let offered = view.offered.expect("the Bears' span is offered");
    let first = view
        .named
        .iter()
        .find(|span| span.end == offered.end)
        .copied()
        .expect("the window's first span");
    assert!(first.start < offered.start, "{:?}", view.named);
    assert_eq!(asks, 2);

    let (mut runner, bears, elves, _) = gond_board(db, None);
    let asks = gond_cycle(&mut runner, bears, elves, |_| {});
    assert!(
        is_offer(runner.state()),
        "reach: the board without Mobilize offers"
    );
    assert_eq!(asks, 1);
}

/// Hostiles on the Gond board without Mobilize: Giant Growth ("Target creature gets +3/+3 until
/// end of turn.") cast while the Bears' ability is on the stack is not replayable, so that window
/// offers nothing and the next cycle's does; a Forest tapped between the Elves and the Bears is
/// left out of the span the retry offers.
#[test]
fn the_gond_board_hostiles_are_offered_where_the_period_recurs() {
    let Some(db) = shared_card_db() else { return };
    let mut canary =
        crate::loop_shortcut_activation::setup(true, true, LoopDetectionMode::Interactive, db);
    let index =
        crate::loop_shortcut_activation::token_ability_index(canary.runner.state(), canary.host)
            .expect("Gond's granted ability");
    crate::loop_shortcut_activation::activate_and_drive(&mut canary.runner, canary.host, index);
    assert!(is_offer(canary.runner.state()), "reach: the canary offers");

    let (mut runner, bears, elves, growth) = gond_board(db, Some("Giant Growth"));
    let growth = growth.expect("Giant Growth");
    let green = chooses_color(ManaType::Green);
    let tap = ability(runner.state(), elves, true);
    activate(&mut runner, elves, tap);
    settle(&mut runner, &green);
    let make = ability(runner.state(), bears, false);
    activate(&mut runner, bears, make);
    cast(&mut runner, growth, vec![bears], CastPaymentMode::Auto);
    settle(&mut runner, &green);
    assert!(
        !is_offer(runner.state()),
        "the Giant Growth window offers nothing"
    );
    assert!(
        confirm_for_tests(runner.state())
            .iter()
            .all(|(_, verdict)| *verdict == Err(OfferRefusal::IllegalReplayedPlay)),
        "{:?}",
        confirm_for_tests(runner.state())
    );
    gond_cycle(&mut runner, bears, elves, |_| {});
    assert!(is_offer(runner.state()), "the next cycle's window offers");

    let (mut runner, bears, elves, forest) = gond_board(db, Some("Forest"));
    let forest = forest.expect("Forest");
    gond_cycle(&mut runner, bears, elves, |runner| {
        activate(runner, forest, 0);
        settle(runner, &green);
    });
    let view = play_trace_view(runner.state()).expect("a trace");
    let offered = view.offered.expect("the retry offers");
    assert!(view.named[0].start < offered.start, "{:?}", view.named);
}

/// Witherbloom, the Balancer ("Instant and sorcery spells you cast have affinity for creatures.")
/// with Sprout Swarm ("Convoke", "Buyback {3}", "Create a 1/1 green Saproling creature token.") in
/// hand and nine Forests; the opponent holds Murder ("Destroy target creature.") and three Swamps.
fn sprout_swarm_board() -> Option<(GameRunner, ObjectId, ObjectId, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let witherbloom =
        scenario.add_real_card(P0, "Witherbloom, the Balancer", Zone::Battlefield, db);
    let sprout = scenario.add_real_card(P0, "Sprout Swarm", Zone::Hand, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    for _ in 0..9 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    for _ in 0..3 {
        scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    Some((runner, sprout, witherbloom, murder))
}

fn saprolings(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == "Saproling")
        .count()
}

/// CR 733.2a + CR 702.51a: three Sprout Swarm casts spend the Forests and leave three Saprolings,
/// and the window after the third offers the recast: its replay pays by convoke what the recorded
/// cast paid with Forests.
#[test]
fn a_sprout_swarm_ramp_up_is_offered_once_its_forests_are_spent() {
    let Some((mut runner, sprout, _, _)) = sprout_swarm_board() else {
        return;
    };
    for cast in 0..3 {
        assert!(!is_offer(runner.state()), "before cast {cast}");
        runner.cast(sprout).accept_optional().commit();
        settle(&mut runner, &|_| 0);
    }
    assert_eq!(saprolings(runner.state()), 3, "reach: each cast resolved");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
    assert_eq!(
        performance(runner.state()),
        Some(PeriodPerformance::UsesTheStack)
    );
}

/// CR 733.3: the same board with Murder cast in response to the third Sprout Swarm: the span
/// holds both seats' plays and is refused before any replay.
#[test]
fn an_opponents_response_fragments_the_sprout_swarm_span() {
    let Some((mut runner, sprout, witherbloom, murder)) = sprout_swarm_board() else {
        return;
    };
    for _ in 0..2 {
        runner.cast(sprout).accept_optional().commit();
        settle(&mut runner, &|_| 0);
        assert!(!is_offer(runner.state()));
    }
    assert_eq!(
        saprolings(runner.state()),
        2,
        "reach: each cast made a Saproling"
    );
    let before = play_trace_counters();
    runner.cast(sprout).accept_optional().commit();
    act(&mut runner, GameAction::PassPriority);
    cast(
        &mut runner,
        murder,
        vec![witherbloom],
        CastPaymentMode::Auto,
    );
    settle(&mut runner, &names(&[witherbloom]));
    let run = play_trace_counters().since(before);
    let state = runner.state();
    assert_eq!(
        state.objects[&witherbloom].zone,
        Zone::Graveyard,
        "reach: Murder resolved"
    );
    assert_eq!(saprolings(state), 3, "reach: Sprout Swarm resolved");
    assert!(!is_offer(state));
    assert_eq!(
        latest_verdict(state),
        Err(OfferRefusal::Fragmented {
            seats: vec![P0, P1]
        })
    );
    assert_eq!((run.confirm_asks, run.confirm_drives), (1, 0));

    let offered = board_c_offered(BoardCMember::C2SqueeTheImmortal).expect("Board C");
    assert!(
        is_offer(offered.runner.state()),
        "reach: Board C is offered"
    );
}

/// CR 733.2a: Food Chain ("Add X mana of any one color ... Spend this mana only to cast creature
/// spells.") making green cannot recast Squee, the Immortal ({1}{R}{R}) once the red in the pool
/// is spent, so the replay refuses; the same plays with red chosen are offered.
#[test]
fn a_replay_refused_for_want_of_red_mana_is_asked_again_once_food_chain_makes_red() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let food_chain = scenario.add_real_card(P0, "Food Chain", Zone::Battlefield, db);
    let squee = scenario.add_real_card(P0, "Squee, the Immortal", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..6)
            .map(|unit| ManaUnit::new(ManaType::Red, ObjectId(9_900 + unit), false, Vec::new()))
            .collect(),
    );
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let exile_for = |runner: &mut GameRunner, color: ManaType| {
        activate(runner, food_chain, 0);
        act(runner, GameAction::SelectCards { cards: vec![squee] });
        act(
            runner,
            GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(color),
                count: 1,
            },
        );
    };
    for _ in 0..2 {
        exile_for(&mut runner, ManaType::Green);
        assert!(!is_offer(runner.state()), "no offer while green is made");
        cast(&mut runner, squee, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &|_| 0);
        assert!(!is_offer(runner.state()), "no offer while green is made");
    }
    assert_eq!(
        latest_verdict(runner.state()),
        Err(OfferRefusal::IllegalReplayedPlay),
        "reach: the green cycle was refused by its replay"
    );
    exile_for(&mut runner, ManaType::Red);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
}

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// [`altar_board`]'s cards and libraries on `lives.len()` seats, each seat at its entry of `lives`:
/// only the seat count and the life totals differ from that board.
fn altar_board_at(
    payoff: &str,
    lives: &[i32],
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(lives.len() as u8, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for (seat, life) in lives.iter().enumerate() {
        scenario.with_life(PlayerId(seat as u8), *life);
    }
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    scenario.add_real_card(P0, payoff, Zone::Battlefield, db);
    for seat in 0..lives.len() {
        for _ in 0..10 {
            scenario.add_real_card(PlayerId(seat as u8), "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    (runner, altar, gravecrawler)
}

fn lives(state: &GameState) -> Vec<i32> {
    state.players.iter().map(|p| p.life).collect()
}

/// The sources of `state`'s stack entries by name, bottom first.
fn stack_sources(state: &GameState) -> Vec<&str> {
    (state.stack.iter())
        .map(|entry| state.objects[&entry.source_id].name.as_str())
        .collect()
}

/// The first repetition the standing offer's statement no longer describes, read through the
/// period's serialized shape.
fn stated_until(state: &GameState) -> Option<u64> {
    let WaitingFor::LoopShortcut { period, .. } = &state.waiting_for else {
        panic!("no offer: {:?}", state.waiting_for);
    };
    serde_json::to_value(period).expect("the period serializes")["stated_until"].as_u64()
}

/// The seats `events` eliminate, in order.
fn eliminations(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerEliminated { player_id } => Some(*player_id),
            _ => None,
        })
        .collect()
}

/// Each seat `events` record as losing, with its reasons, in order.
fn losses_in(events: &[GameEvent]) -> Vec<(PlayerId, BTreeSet<LossReason>)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerLost { player_id, reasons } => Some((*player_id, reasons.clone())),
            _ => None,
        })
        .collect()
}

fn eliminated(state: &GameState) -> Vec<PlayerId> {
    state
        .players
        .iter()
        .filter(|p| p.is_eliminated)
        .map(|p| p.id)
        .collect()
}

/// Casts Gravecrawler and sacrifices it to the Altar, up to three cycles, until the engine offers
/// the loop; each seat in `drained` loses exactly 1 life per sacrifice, and a payoff's target
/// prompt is answered with P1.
fn drain_to_offer(
    runner: &mut GameRunner,
    altar: ObjectId,
    gravecrawler: ObjectId,
    drained: &[PlayerId],
) {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action)
            + chooses_color(ManaType::Black)(action)
            + i32::from(matches!(
                action,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1))
                }
            ))
    };
    for cycle in 0..3 {
        cast(runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(runner, &score);
        let before = lives(runner.state());
        let index = ability(runner.state(), altar, true);
        activate(runner, altar, index);
        settle(runner, &score);
        let after = lives(runner.state());
        for seat in drained {
            let seat = usize::from(seat.0);
            assert_eq!(after[seat], before[seat] - 1, "reach: cycle {cycle}");
        }
        if is_offer(runner.state()) {
            return;
        }
    }
}

/// The offer standing at `state`, asserted to be a recorded period offered exactly `count`
/// repetitions with that capacity; its certificate.
fn bounded_recorded_offer(state: &GameState, count: u32) -> &LoopCertificate {
    let WaitingFor::LoopShortcut {
        certificate,
        schema,
        ..
    } = &state.waiting_for
    else {
        panic!("no offer: {:?}", latest_verdict(state));
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(count));
    assert_eq!(schema.deliverable_capacity, count);
    assert_eq!(certificate.win_kind, Some(WinKind::LethalDamage));
    certificate
}

/// The board after `count` repetitions are declared and accepted on a clone of `state`.
fn taken(state: &GameState, count: u32) -> GameState {
    let mut runner = GameRunner::from_state(state.clone());
    take(&mut runner, count);
    runner.state().clone()
}

/// CR 733.2a: a count past the last predicted crossing is refused at its declaration, before any
/// seat is asked or any cycle performed.
fn assert_declaration_refused(state: &GameState, count: u32) {
    let mut runner = GameRunner::from_state(state.clone());
    act(
        &mut runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    );
    let after = runner.state();
    assert_eq!(after.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(lives(after), lives(state));
    assert!(eliminated(after).is_empty());
}

/// CR 704.5a + CR 733.2a + CR 800.4a: Phyrexian Altar ("Sacrifice a creature: Add one mana of any
/// color.") recurring Gravecrawler beside Zulaport Cutthroat ("Whenever this creature or another
/// creature you control dies, each opponent loses 1 life and you gain 1 life.") or Blood Artist
/// ("Whenever this creature or another creature dies, target player loses 1 life and you gain 1
/// life.") is offered exactly as many repetitions as P1 has life, and a take performs the count it
/// declares.
#[test]
fn an_altar_zulaport_period_is_offered_a_bounded_shortcut_and_taken() {
    let Some(db) = shared_card_db() else { return };
    for payoff in ["Zulaport Cutthroat", "Blood Artist"] {
        let (mut runner, altar, gravecrawler) = altar_board(Some(payoff), db);
        drain_to_offer(&mut runner, altar, gravecrawler, &[P1]);
        let offered = runner.state().clone();
        let life = offered.players[1].life;
        let l = life as u32;
        let certificate = bounded_recorded_offer(&offered, l);
        let per_cycle = certificate
            .per_cycle
            .as_ref()
            .and_then(engine::analysis::resource::PeriodSignature::every_repetition)
            .unwrap_or_else(|| panic!("{payoff}: a signed offer"));
        assert_eq!(
            per_cycle.delta.life,
            [(P0, 1), (P1, -1)].into_iter().collect(),
            "{payoff}"
        );
        assert!(
            certificate.unbounded.contains(&ResourceAxis::Casts)
                && certificate.rising.contains(&ResourceAxis::Casts),
            "{payoff}: each repetition casts Gravecrawler, got {:?} / {:?}",
            certificate.unbounded,
            certificate.rising
        );
        let WaitingFor::LoopShortcut { declaration, .. } = &offered.waiting_for else {
            panic!("{payoff}: an offer");
        };
        // The offer's own declaration carries the period's recorded answers, Phyrexian Altar's
        // colour among them.
        assert!(
            engine::ai_support::candidate_actions(&offered)
                .iter()
                .any(|candidate| candidate.action
                    == GameAction::DeclareShortcut {
                        count: IterationCount::Fixed(l),
                        template: declaration.clone(),
                    }),
            "{payoff}: the AI proposer may declare the offer"
        );

        let three = taken(&offered, 3);
        assert_eq!(
            lives(&three),
            [offered.players[0].life + 3, life - 3],
            "{payoff}"
        );
        assert_eq!(three.waiting_for, WaitingFor::Priority { player: P0 });
        assert!(eliminated(&three).is_empty(), "{payoff}");

        let mut runner = GameRunner::from_state(offered.clone());
        let events = take(&mut runner, l);
        let all = runner.state();
        assert_eq!(
            all.waiting_for,
            WaitingFor::GameOver { winner: Some(P0) },
            "{payoff}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| **event == GameEvent::GameOver { winner: Some(P0) })
                .count(),
            1,
            "{payoff}"
        );
        assert_eq!(eliminated(all), [P1], "{payoff}");

        assert_declaration_refused(&offered, l + 1);
    }
}

/// The Altar–Zulaport drain with P0 a few life short of `i32::MAX`: each repetition gains P0 1
/// life, so P0's representable life gains bind before P1's CR 704.5a threshold. The loss-axis
/// offer states those repetitions rather than P1's life, and its take lands P0 on the limit
/// (#10543). An engine limit, not a rule: CR 119.3 sets no maximum.
#[test]
fn an_altar_zulaport_offer_near_the_life_limit_states_the_representable_repetitions() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) =
        altar_board_at("Zulaport Cutthroat", &[i32::MAX - 12, 20], db);
    drain_to_offer(&mut runner, altar, gravecrawler, &[P1]);
    let offered = runner.state().clone();
    let representable = (i32::MAX - offered.players[0].life) as u32;
    assert!(
        representable < offered.players[1].life as u32,
        "reach guard: P0's gains bind before P1's life ({representable} vs {})",
        offered.players[1].life
    );
    // P1's loss is not reached within the stated count, so the offer ends on no win.
    let WaitingFor::LoopShortcut {
        certificate,
        schema,
        ..
    } = &offered.waiting_for
    else {
        panic!("no offer: {:?}", latest_verdict(&offered));
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(representable));
    assert_eq!(schema.deliverable_capacity, representable);
    assert_eq!(certificate.win_kind, None);

    let all = taken(&offered, representable);
    assert_eq!(
        lives(&all),
        [i32::MAX, offered.players[1].life - representable as i32]
    );
    assert_eq!(all.waiting_for, WaitingFor::Priority { player: P0 });
    assert_declaration_refused(&offered, representable + 1);
}

/// Drives P0's Phyrexian Altar + Gravecrawler loop on four seats, with `payoffs` beside Walking
/// Corpse, each of `placements` on its seat, `enchanting`'s Aura under its seat attached to the
/// first placement, and each of `starting` at its life, every trigger aimed at `aim`, to the offer.
fn four_seat_altar_offer(
    db: &CardDatabase,
    payoffs: &[&str],
    placements: &[(PlayerId, &str)],
    enchanting: Option<(PlayerId, &str)>,
    starting: &[(PlayerId, i32)],
    aim: PlayerId,
) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    for card in payoffs.iter().chain(&["Walking Corpse"]) {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    let placed: Vec<ObjectId> = placements
        .iter()
        .map(|&(seat, card)| scenario.add_real_card(seat, card, Zone::Battlefield, db))
        .collect();
    let aura =
        enchanting.map(|(seat, card)| (seat, scenario.add_real_card(seat, card, Zone::Hand, db)));
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Battlefield, db);
    for seat in 0..4 {
        for _ in 0..50 {
            scenario.add_real_card(PlayerId(seat), "Swamp", Zone::Library, db);
        }
    }
    for &(seat, life) in starting {
        scenario.with_life(seat, life);
    }
    let mut runner = scenario.build();
    if let Some((seat, aura)) = aura {
        let state = runner.state_mut();
        remove_from_zone(state, aura, Zone::Hand, seat);
        add_to_zone(state, aura, Zone::Battlefield, seat);
        state.objects.get_mut(&aura).expect("the Aura exists").zone = Zone::Battlefield;
        attach_to(state, aura, placed[0]);
        state.layers_dirty.mark_full();
    }
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action)
            + chooses_color(ManaType::Black)(action)
            + i32::from(
                matches!(
                    action,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(seat))
                    } if *seat == aim
                ) || matches!(action, GameAction::DecideOptionalEffect { accept: true }),
            )
    };
    for _ in 0..6 {
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    runner
}

/// CR 603.3d + CR 601.2c + CR 800.4a + CR 104.2a: on four seats, P0 sacrifices Gravecrawler to
/// Phyrexian Altar and recasts it beside a death trigger aimed at one seat: Blood Artist ("Whenever
/// this creature or another creature dies, target player loses 1 life and you gain 1 life."),
/// Spiteful Prankster ("Whenever another creature dies, this creature deals 1 damage to target
/// player or planeswalker."), Blood Artist beside Extractor Demon ("Whenever another creature
/// leaves the battlefield, you may have target player mill two cards."), or Blood Artist beside
/// Spiteful Prankster, with or without an opponent's Energy Field ("Prevent all damage that would
/// be dealt to you by sources you don't control." / "When a card is put into your graveyard from
/// anywhere, sacrifice this enchantment.") or Fiendish Duo ("First strike (This creature deals
/// combat damage before creatures without first strike.)" / "If a source would deal damage to an
/// opponent, it deals double that damage to that player instead."). Each trigger's target is
/// chosen as it goes on the stack, so the period re-aims at each seat left, and P0 wins. With every
/// slot taking life, P1 leaves at repetition 19, P2 at 39 and P3 at 59, or at 9, 19 and 29 when
/// Blood Artist and Spiteful Prankster both take 1; aimed at P2 or P3 instead, both taking 1 still
/// win at 29. A slot that
/// took nothing at P1 (Extractor Demon's mill, or Prankster's damage under Energy Field, CR 615.6)
/// keeps P1, so P2 leaves at 21, P3 at 41 and P1 at 59. Prankster measured taking nothing at Energy
/// Field's controller stays there while Blood Artist drains the others, so with the record aimed at
/// P2 and the Field under P1, or aimed at P1 and the Field under P3, P0 wins at 57. Under P1's
/// Fiendish Duo, P1 is not its own opponent and takes 2 a repetition: 29; under P2's, P1 takes 3 a
/// repetition until it leaves in repetition 6, and P2 leaves with the Duo (CR 800.4a) in 16: 26.
/// Under P1's Duo with the record aimed at P2 at 17, Prankster takes 1 at P2 once P1 has left with
/// the Duo, so P1 leaves at 11, P2 at 18 and P3 at 28: 28.
/// Palisade Giant ("All damage that would be dealt to you and other permanents you control is
/// dealt to this creature instead.") takes Prankster's damage in its controller's place until a
/// seventh destroys it (CR 614.1a + CR 704.5g), so Prankster leaves the Giant's seat after the hits
/// it survives while Blood Artist drains that seat first: 32 under P3 with the record aimed at P1,
/// and 32 under P1 or P2 aimed there, the Giant already marked once. Beside P1's Fiendish Duo, the
/// route reaches P3 after P1 has left, and the Duo leaves with P1 (CR 800.4a), so Prankster's damage
/// at P3 meets the Giant alone and no replacement order is named: 32. With P1 at 12 and the Giant
/// under P3, P1 leaves at 15, before the Giant's seat, and Prankster moves on when P1 leaves: 28.
/// The record aims at one seat alone, so its own declaration reaches that seat's departure: 19, 9
/// when both slots take 1, or 6 when P1 or P2 takes 3. When the Giant shares that seat, its death
/// (CR 704.5g) triggers Blood Artist and Prankster once more in a repetition, and the declaration
/// answers them with their sources' pins, so it reaches 32 and no suggestion is published.
#[test]
fn a_single_player_death_trigger_on_four_seats_re_aims_at_each_seat_left() {
    let Some(db) = shared_card_db() else { return };
    let prankster_artist = &["Blood Artist", "Spiteful Prankster"][..];
    for (payoffs, placements, aim, frame, count, own, end) in [
        (
            &["Blood Artist"][..],
            &[][..],
            P1,
            [21, 19, 20, 20],
            59,
            19,
            [80, 0, 0, 0],
        ),
        (
            &["Spiteful Prankster"][..],
            &[][..],
            P1,
            [20, 19, 20, 20],
            59,
            19,
            [20, 0, 0, 0],
        ),
        (
            &["Blood Artist", "Extractor Demon"][..],
            &[][..],
            P1,
            [21, 19, 20, 20],
            59,
            19,
            [80, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[(P1, "Energy Field")][..],
            P1,
            [21, 19, 20, 20],
            59,
            19,
            [80, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[][..],
            P1,
            [21, 18, 20, 20],
            29,
            9,
            [50, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[(P1, "Energy Field")][..],
            P2,
            [21, 20, 18, 20],
            57,
            9,
            [78, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[(P3, "Energy Field")][..],
            P1,
            [21, 18, 20, 20],
            57,
            9,
            [78, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[][..],
            P2,
            [21, 20, 18, 20],
            29,
            9,
            [50, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[][..],
            P3,
            [21, 20, 20, 18],
            29,
            9,
            [50, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[(P1, "Fiendish Duo")][..],
            P1,
            [21, 18, 20, 20],
            29,
            9,
            [50, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[(P2, "Fiendish Duo")][..],
            P1,
            [21, 17, 20, 20],
            26,
            6,
            [46, 0, 0, 0],
        ),
        (
            prankster_artist,
            &[(P1, "Fiendish Duo")][..],
            P2,
            [21, 20, 17, 20],
            28,
            6,
            [49, 0, 0, 0],
        ),
    ] {
        let label = format!("{payoffs:?} {placements:?} {aim:?}");
        let walks = perf_counters::defender_walk_runs();
        let mut runner = four_seat_altar_offer(db, payoffs, placements, None, &[], aim);
        assert_eq!(
            perf_counters::defender_walk_runs() - walks,
            0,
            "{label}: a kept run that wins is not walked"
        );
        assert_suggestion_wins(
            &mut runner,
            &label,
            payoffs.len(),
            frame,
            count,
            Some(engine::analysis::decision_template::RepetitionBound::Measured),
            own,
            end,
        );
    }
    // `walked`: the kept run stops at a departed seat with no win (CR 800.4a), so the walk runs.
    for (placements, starting, aim, frame, count, own, end, walked) in [
        (
            &[(P3, "Palisade Giant")][..],
            &[][..],
            P1,
            [21, 18, 20, 20],
            32,
            9,
            [53, 0, 0, 0],
            false,
        ),
        (
            &[(P1, "Palisade Giant")][..],
            &[][..],
            P1,
            [21, 19, 20, 20],
            32,
            32,
            [53, 0, 0, 0],
            true,
        ),
        (
            &[(P2, "Palisade Giant")][..],
            &[][..],
            P2,
            [21, 20, 19, 20],
            32,
            32,
            [53, 0, 0, 0],
            true,
        ),
        (
            &[(P3, "Palisade Giant"), (P1, "Fiendish Duo")][..],
            &[][..],
            P1,
            [21, 18, 20, 20],
            32,
            9,
            [53, 0, 0, 0],
            false,
        ),
        (
            &[(P3, "Palisade Giant")][..],
            &[(P1, 12)][..],
            P1,
            [21, 10, 20, 20],
            28,
            5,
            [49, 0, 0, 0],
            false,
        ),
    ] {
        let label = format!("{placements:?} {starting:?}, aim {aim:?}");
        let (walks, requests, performances) = (
            perf_counters::defender_walk_runs(),
            perf_counters::declared_performance_requests(),
            perf_counters::declared_performances(),
        );
        let mut runner =
            four_seat_altar_offer(db, prankster_artist, placements, None, starting, aim);
        let walks = perf_counters::defender_walk_runs() - walks;
        assert_eq!(walks > 0, walked, "{label}: {walks} defender runs");
        if walked {
            let requests = perf_counters::declared_performance_requests() - requests;
            let performances = perf_counters::declared_performances() - performances;
            assert!(
                performances < requests,
                "{label}: an equal declaration is performed once: {performances} of {requests}"
            );
            assert!(
                performances < walks,
                "{label}: candidate runs resume at their stops: {performances} from the frame for {walks} runs"
            );
        }
        let WaitingFor::LoopShortcut {
            schema,
            declaration,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("{label}: no offer: {:?}", latest_verdict(runner.state()));
        };
        if placements.iter().any(|(_, name)| *name == "Palisade Giant") && walked {
            assert_eq!(stated_until(runner.state()), Some(1), "{label}");
        }
        assert_eq!(
            replacement_places(
                runner.state(),
                schema
                    .suggestion(declaration.as_ref())
                    .map_or(&[][..], |declared| &declared.decisions),
                &schema.points,
            ),
            (Vec::new(), Vec::new()),
            "{label}: no replacement order is declared or published"
        );
        assert_suggestion_wins(&mut runner, &label, 2, frame, count, None, own, end);
    }
}

/// CR 733.2a + CR 800.4a: on four seats, P0 sacrifices Gravecrawler to Phyrexian Altar and recasts
/// it beside Blood Artist ("Whenever this creature or another creature dies, target player loses 1
/// life and you gain 1 life.") and Spiteful Prankster ("Whenever another creature dies, this
/// creature deals 1 damage to target player or planeswalker."), every trigger aimed at P1, whose
/// Palisade Giant ("All damage that would be dealt to you and other permanents you control is dealt
/// to this creature instead.") is already marked once. Each defender candidate the walk runs from
/// its kept run's stop reaches the record, ending, repetitions and position its run from the frame
/// reaches, and the offer still counts 32.
#[test]
fn a_defender_run_resumed_at_its_stop_reaches_what_its_run_from_the_frame_reaches() {
    let db = shared_card_db().expect("card db");
    let checks = engine::game::period_confirm::ResumedRunsChecked::enter();
    let runner = four_seat_altar_offer(
        db,
        &["Blood Artist", "Spiteful Prankster"],
        &[(P1, "Palisade Giant")],
        None,
        &[],
        P1,
    );
    assert!(checks.checked() > 0, "a candidate run resumes at a stop");
    assert_eq!(offer_of(runner.state()).1, IterationCount::Fixed(32));
    assert_eq!(stated_until(runner.state()), Some(1));
}

/// CR 733.2a: on the Blood Artist, Spiteful Prankster and Palisade Giant board, the defender walk
/// keeps where its candidates' repetitions started, and taking the offer, which nothing resumes
/// from, keeps none.
#[test]
fn a_take_keeps_no_repetition_start() {
    use engine::game::period_batch::repetition_starts_kept;

    let db = shared_card_db().expect("card db");
    let before = repetition_starts_kept();
    let mut runner = four_seat_altar_offer(
        db,
        &["Blood Artist", "Spiteful Prankster"],
        &[(P1, "Palisade Giant")],
        None,
        &[],
        P1,
    );
    let offered = repetition_starts_kept();
    assert!(offered > before, "reach: the defender walk keeps starts");
    assert_eq!(stated_until(runner.state()), Some(1));
    let batched = perf_counters::period_batch_counters();
    take(&mut runner, 32);
    assert!(
        perf_counters::period_batch_counters()
            .since(batched)
            .performed
            > 0,
        "reach: the take performs repetitions"
    );
    assert_eq!(repetition_starts_kept(), offered, "the take keeps no start");
}

/// Each CR 616.1 replacement-order pin among `pins`, as its effect source's name and place, and each
/// published `Order` point among `points`, as its source's name, place and number of places.
#[allow(clippy::type_complexity)]
fn replacement_places(
    state: &GameState,
    pins: &[PinnedDecision],
    points: &[engine::analysis::decision_template::DecisionPoint],
) -> (Vec<(String, u8)>, Vec<(String, u8, u8)>) {
    use engine::analysis::decision_template::{ChoicePoint, DecisionPointKind};
    use engine::types::game_state::YieldTarget;
    let name = |source: &YieldTarget| {
        let YieldTarget::ThisObject { source_id, .. } = source else {
            panic!("an object source, got {source:?}");
        };
        state.objects[source_id].name.clone()
    };
    (
        pins.iter()
            .filter_map(|pin| match pin {
                PinnedDecision::Order { slot, pos }
                    if slot.point == ChoicePoint::ReplacementOrder =>
                {
                    Some((name(&slot.source), *pos))
                }
                _ => None,
            })
            .collect(),
        points
            .iter()
            .filter_map(|point| match point.kind {
                DecisionPointKind::Order { pos, positions } => {
                    Some((name(&point.slot.source), pos, positions))
                }
                _ => None,
            })
            .collect(),
    )
}

/// Asserts the offer standing in `runner` (`label`) at its frame — `stack` triggers, lives `frame`
/// — publishes `count` with P0 winning beside its own declaration's `own`, with `bound` as its
/// repetition bound where given, and that taking its suggestion, or its own declaration where none
/// is published, at `count` ends the game once with P0 the winner at lives `end`.
#[allow(clippy::too_many_arguments)]
fn assert_suggestion_wins(
    runner: &mut GameRunner,
    label: &str,
    stack: usize,
    frame: [i32; 4],
    count: u32,
    bound: Option<engine::analysis::decision_template::RepetitionBound>,
    own: u32,
    end: [i32; 4],
) {
    let offered = runner.state().clone();
    assert_eq!(
        (offered.stack.len(), lives(&offered)),
        (stack, frame.to_vec()),
        "reach {label}: the triggers stand at the offer frame"
    );
    let WaitingFor::LoopShortcut {
        schema,
        predicted_winner,
        declaration,
        ..
    } = &offered.waiting_for
    else {
        panic!("{label}: no offer: {:?}", latest_verdict(&offered));
    };
    assert_eq!(
        (&schema.iteration_count, *predicted_winner),
        (&IterationCount::Fixed(count), Some(P0)),
        "{label}"
    );
    if let Some(bound) = bound {
        assert_eq!(schema.repetition_bound, bound, "{label}");
    }
    bounded_recorded_offer(&offered, count);
    assert_eq!(
        declaration.as_ref().map(|own| own.replay.clone()),
        Some(ReplayMode::Scheduled {
            count: IterationCount::Fixed(own)
        }),
        "{label}"
    );
    let suggestion = schema
        .suggestion(declaration.as_ref())
        .cloned()
        .unwrap_or_else(|| panic!("{label}: a declaration"));
    assert_eq!(
        suggestion.replay,
        ReplayMode::Scheduled {
            count: IterationCount::Fixed(count)
        },
        "{label}"
    );

    let mut events = act_events(
        runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: Some(suggestion),
        },
    );
    events.extend(accept(runner));
    let taken = runner.state();
    assert_eq!(
        taken.waiting_for,
        WaitingFor::GameOver { winner: Some(P0) },
        "{label}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::GameOver { .. }))
            .count(),
        1,
        "{label}"
    );
    assert_eq!(
        (lives(taken), eliminated(taken)),
        (end.to_vec(), vec![P1, P2, P3]),
        "{label}"
    );
}

/// Takes the offer standing in `runner` at its published count with its suggestion, and returns
/// the events.
fn take_suggestion(runner: &mut GameRunner) -> Vec<GameEvent> {
    let WaitingFor::LoopShortcut { schema, .. } = &runner.state().waiting_for else {
        panic!("an offer stands, got {:?}", runner.state().waiting_for);
    };
    let count = schema.iteration_count.clone();
    let template = schema.suggested_declaration.clone();
    let mut events = act_events(runner, GameAction::DeclareShortcut { count, template });
    events.extend(accept(runner));
    events
}

/// P0's four-seat Altar loop with Blood Artist and Spiteful Prankster, two Palisade Giants under P2,
/// one under P3 and Fiendish Duo under P1, every trigger aimed at P1, at its offer, with the order
/// its own declaration places as published candidates name them. The offer counts 37 with P0
/// winning and publishes no suggestion; the declaration names P2's order as the confirmer met it
/// while P1 lived (CR 616.1): both of P2's Giants, then the Duo.
fn giants_and_duo_offer(db: &CardDatabase) -> (GameRunner, Vec<(String, String)>) {
    let runner = four_seat_altar_offer(
        db,
        &["Blood Artist", "Spiteful Prankster"],
        &[
            (P2, "Palisade Giant"),
            (P2, "Palisade Giant"),
            (P3, "Palisade Giant"),
            (P1, "Fiendish Duo"),
        ],
        None,
        &[],
        P1,
    );
    let offered = runner.state();
    assert_eq!(
        (offered.stack.len(), lives(offered)),
        (2, vec![21, 18, 20, 20]),
        "reach: the triggers stand at the offer frame"
    );
    let WaitingFor::LoopShortcut {
        schema,
        predicted_winner,
        declaration,
        ..
    } = &offered.waiting_for
    else {
        panic!("no offer: {:?}", latest_verdict(offered));
    };
    assert_eq!(
        (
            &schema.iteration_count,
            *predicted_winner,
            schema.suggested_declaration.is_none()
        ),
        (&IterationCount::Fixed(37), Some(P0), true)
    );
    assert_eq!(stated_until(offered), Some(9));
    let declaration = declaration.as_ref().expect("the offer's own declaration");
    assert_eq!(
        declaration.replay,
        ReplayMode::Scheduled {
            count: IterationCount::Fixed(37)
        }
    );
    let order = declared_order(offered, declaration);
    assert_eq!(
        order
            .iter()
            .map(|(seat, (_, name))| (*seat, name.as_str()))
            .collect::<Vec<_>>(),
        [
            (P2, "Palisade Giant"),
            (P2, "Palisade Giant"),
            (P1, "Fiendish Duo")
        ],
        "P2's order, its Giants first"
    );
    assert_ne!(order[0].1, order[1].1, "both of P2's Giants are placed");
    let stated = order.into_iter().map(|(_, named)| named).collect();
    (runner, stated)
}

/// The CR 616.1 replacement order `declaration` pins, in place order, as each placed object's
/// controller and the reference and name a published candidate gives it.
fn declared_order(
    state: &GameState,
    declaration: &engine::analysis::decision_template::DecisionTemplate,
) -> Vec<(PlayerId, (String, String))> {
    let mut places: Vec<(u8, PlayerId, (String, String))> = declaration
        .decisions
        .iter()
        .filter_map(|decision| match decision {
            PinnedDecision::Order { slot, pos } if slot.point == ChoicePoint::ReplacementOrder => {
                let YieldTarget::ThisObject { source_id, .. } = &slot.source else {
                    panic!("an object source, got {:?}", slot.source);
                };
                let object = &state.objects[source_id];
                Some((
                    *pos,
                    object.controller,
                    (source_id.0.to_string(), object.name.clone()),
                ))
            }
            _ => None,
        })
        .collect();
    places.sort_by_key(|(pos, ..)| *pos);
    places
        .into_iter()
        .map(|(_, seat, named)| (seat, named))
        .collect()
}

/// Each published `Order` point among `points`, as whether it is read-only and the objects its
/// candidates name among `candidates`, in order.
fn order_statements(
    points: &[InteractionShortcutPoint],
    candidates: &[engine::types::interaction::InteractionChoice],
) -> Vec<(bool, Vec<(String, String)>)> {
    use engine::types::interaction::InteractionPresentationSurface;
    points
        .iter()
        .filter(|point| point.kind == InteractionShortcutPointKind::Order)
        .map(|point| {
            let named = point
                .candidate_ids
                .iter()
                .map(|id| {
                    candidates
                        .iter()
                        .find(|choice| choice.id == *id)
                        .and_then(|choice| {
                            choice.surfaces.iter().find_map(|surface| match surface {
                                InteractionPresentationSurface::Object {
                                    reference,
                                    name: Some(name),
                                    ..
                                } => Some((reference.clone(), name.clone())),
                                _ => None,
                            })
                        })
                        .unwrap_or_else(|| panic!("candidate {id:?} names an object"))
                })
                .collect();
            (point.read_only, named)
        })
        .collect()
}

/// The candidates an interaction opportunity publishes.
fn opportunity_candidates(
    opportunity: &InteractionOpportunity,
) -> &[engine::types::interaction::InteractionChoice] {
    match &opportunity.response {
        InteractionOpportunityResponse::Schema { candidates, .. } => candidates,
        other => panic!("a schema opportunity, got {other:?}"),
    }
}

/// CR 616.1 + CR 733.2a: Spiteful Prankster's damage at P2 while P1 lives meets Fiendish Duo's "If a
/// source would deal damage to an opponent, it deals double that damage to that player instead."
/// and both of P2's Palisade Giants' "All damage that would be dealt to you and other permanents you
/// control is dealt to this creature instead.", an order the record never made. The offer publishes
/// its own declaration's order as read-only points, so accepting it through the interaction
/// response declares that order from the confirmed period and the take wins at 37.
#[test]
fn a_replacement_order_the_record_never_made_is_declared_through_the_ingress() {
    use engine::analysis::decision_template::{
        AnnouncementSubject, DecisionPointKind, TargetPin, TargetSchedule,
    };
    use engine::types::interaction::AmountAssignment;
    let Some(db) = shared_card_db() else { return };
    let (runner, stated) = giants_and_duo_offer(db);
    let offered = runner.state().clone();
    let WaitingFor::LoopShortcut {
        schema,
        declaration,
        ..
    } = &offered.waiting_for
    else {
        unreachable!("the board offers");
    };
    let count = 37;
    let suggestion = schema
        .suggestion(declaration.as_ref())
        .cloned()
        .expect("the offer's own declaration");

    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    assert_eq!(
        order_statements(points, opportunity_candidates(opportunity)),
        vec![(true, stated), (true, Vec::new()), (true, Vec::new())],
        "the place-0 point states the order; the others state nothing"
    );
    // The suggestion's own announcement sequences, named through the published candidates.
    let pins: Vec<InteractionShortcutPin> = points
        .iter()
        .zip(&schema.points)
        .filter_map(|(point, published)| {
            let DecisionPointKind::Targets { legal_targets, .. } = &published.kind else {
                return None;
            };
            let targets = suggestion
                .decisions
                .iter()
                .find_map(|decision| match decision {
                    PinnedDecision::Targets { slot, targets } if *slot == published.slot => {
                        Some(targets)
                    }
                    _ => None,
                })?;
            let [TargetPin::Scheduled(TargetSchedule::Piecewise(segments))] = targets.as_slice()
            else {
                panic!("a piecewise suggestion, got {targets:?}");
            };
            let named: Vec<AmountAssignment> = segments
                .iter()
                .enumerate()
                .filter_map(|(k, (start, ranking))| {
                    let end = segments.get(k + 1).map_or(count, |(next, _)| *next);
                    let amount = count.min(end).saturating_sub(*start);
                    let AnnouncementSubject::Seat(seat) = ranking.head() else {
                        panic!("a seat segment, got {ranking:?}");
                    };
                    let at = legal_targets
                        .iter()
                        .position(|target| *target == TargetRef::Player(*seat))?;
                    (amount > 0).then(|| AmountAssignment {
                        choice_id: point.candidate_ids[at].clone(),
                        amount,
                    })
                })
                .collect();
            Some(InteractionShortcutPin {
                group: point.group,
                choice_ids: named.iter().map(|part| part.choice_id.clone()).collect(),
                amounts: named,
            })
        })
        .collect();
    assert_eq!(
        pins.len(),
        2,
        "reach: both announced-target points are answered"
    );
    let submission = InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Shortcut {
            decision: InteractionShortcutDecision::AcceptSuggested,
            pins,
        },
    };
    let template = match resolve_interaction_response(&bound, P0, &submission) {
        Ok(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(37),
            template: Some(template),
        }) => template,
        other => panic!(
            "the response mints a declaration of 37; got {:?}",
            other.map_err(|error| error.code)
        ),
    };
    let orders = |decisions: &[PinnedDecision]| -> Vec<PinnedDecision> {
        decisions
            .iter()
            .filter(|decision| matches!(decision, PinnedDecision::Order { .. }))
            .cloned()
            .collect()
    };
    let suggested = orders(&suggestion.decisions);
    assert_eq!(
        suggested.len(),
        3,
        "reach: the declaration places the order"
    );
    assert_eq!(orders(&template.decisions), suggested);

    let mut declared = bound.clone();
    assert!(submit_interaction(&mut declared, P0, submission).is_ok());
    let mut runner = GameRunner::from_state(declared);
    accept(&mut runner);
    let taken = runner.state();
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(lives(taken), [60, 0, 0, 0]);
}

/// CR 616.1 + CR 800.4a + CR 733.2a: the declaration names P2's order as the confirmer met it while
/// P1 lived, both of P2's Palisade Giants and then Fiendish Duo. Once P1 leaves with the Duo, each
/// Spiteful Prankster hit at P2 meets the two Giants alone and is answered from the first two
/// places, so the take wins at 37. Re-aimed at P3, Prankster's damage meets P3's Giant and the Duo,
/// an order the declaration places only the Duo of; it describes no choice of P3's, so nothing is
/// performed and the declaration is handed back with P3's Giant unmarked. Re-aimed at P2, it is
/// performed.
#[test]
fn a_second_seats_order_the_offer_does_not_name_is_never_answered_from_the_first() {
    use engine::analysis::decision_template::{
        AnnouncementSubject, Ranking, TargetPin, TargetSchedule,
    };
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _) = giants_and_duo_offer(db);
    let offered = runner.state().clone();
    let WaitingFor::LoopShortcut { declaration, .. } = &offered.waiting_for else {
        unreachable!("the board offers");
    };
    let declaration = declaration.clone().expect("the offer's own declaration");

    let mut events = act_events(
        &mut runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(37),
            template: Some(declaration.clone()),
        },
    );
    events.extend(accept(&mut runner));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::GameOver { .. }))
            .count(),
        1,
        "the take ends the game once"
    );
    let taken = runner.state();
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(lives(taken), [60, 0, 0, 0]);

    let prankster = offered
        .objects
        .iter()
        .find(|(_, object)| object.name == "Spiteful Prankster")
        .map(|(id, _)| *id)
        .expect("Spiteful Prankster");
    let p3_giant = offered
        .objects
        .iter()
        .find(|(_, object)| object.name == "Palisade Giant" && object.controller == P3)
        .map(|(id, _)| *id)
        .expect("P3's Palisade Giant");
    let re_aimed = |seat: PlayerId| {
        let mut partial = declaration.clone();
        let mut re_aimed = 0;
        for decision in &mut partial.decisions {
            if let PinnedDecision::Targets { slot, targets } = decision {
                if matches!(slot.source, YieldTarget::ThisObject { source_id, .. } if source_id == prankster)
                {
                    *targets = vec![TargetPin::Scheduled(TargetSchedule::Constant(
                        Ranking::one(AnnouncementSubject::Seat(seat)),
                    ))];
                    re_aimed += 1;
                }
            }
        }
        assert_eq!(
            re_aimed, 1,
            "reach: Prankster's announced target is re-aimed at {seat:?}"
        );
        let mut runner = GameRunner::from_state(offered.clone());
        act(
            &mut runner,
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(3),
                template: Some(partial),
            },
        );
        runner
    };
    let handed_back = re_aimed(P3);
    assert_eq!(
        handed_back.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the declaration is handed back, no reply window"
    );
    assert_eq!(lives(handed_back.state()), [21, 18, 20, 20]);
    assert_eq!(
        handed_back.state().objects[&p3_giant].damage_marked(Reader::Outside),
        0
    );

    let mut performed = re_aimed(P2);
    assert!(
        matches!(
            performed.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ),
        "re-aimed at P2, the declaration opens the reply window"
    );
    accept(&mut performed);
    assert_eq!(lives(performed.state()), [24, 14, 20, 20]);
}

/// CR 733.2b: P2, whose order Spiteful Prankster's damage meets (Fiendish Duo's "If a source would
/// deal damage to an opponent, it deals double that damage to that player instead." and both of its
/// Palisade Giants' "All damage that would be dealt to you and other permanents you control is dealt
/// to this creature instead."), needs the order the proposal names for it to shorten where it would
/// choose otherwise. It is public proposal text, so each responder, chooser or not, is shown both
/// Giants then Fiendish Duo, as the proposer's offer states it.
#[test]
fn a_declared_replacement_order_is_stated_to_every_responder() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, stated) = giants_and_duo_offer(db);
    let offered = runner.state().clone();
    let (_, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    assert_eq!(
        order_statements(points, opportunity_candidates(opportunity)),
        vec![
            (true, stated.clone()),
            (true, Vec::new()),
            (true, Vec::new())
        ],
        "the proposer's offer states the order at place 0"
    );

    let WaitingFor::LoopShortcut { schema, .. } = &offered.waiting_for else {
        panic!("no offer: {:?}", latest_verdict(&offered));
    };
    let count = schema.iteration_count.clone();
    let template = schema.suggested_declaration.clone();
    act(&mut runner, GameAction::DeclareShortcut { count, template });
    let mut responders = Vec::new();
    while let WaitingFor::RespondToShortcut { player, .. } = runner.state().waiting_for.clone() {
        let mut bound = runner.state().clone();
        bind_interaction_authority(&mut bound, InteractionSessionId("respond".into()))
            .expect("valid interaction authority binding");
        let filtered = filter_state_for_viewer(&bound, player);
        let view = derive_viewer_interaction(&bound, &filtered, player);
        let (opportunity, points) = view
            .opportunities
            .iter()
            .find_map(|opportunity| match &opportunity.response {
                InteractionOpportunityResponse::Schema {
                    spec: InteractionResponseSpec::ShortcutReply { points, .. },
                    ..
                } => Some((opportunity, points.as_slice())),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{player:?} is asked to reply"));
        assert_eq!(
            points
                .iter()
                .filter(|point| point.kind == InteractionShortcutPointKind::Targets)
                .count(),
            2,
            "reach: {player:?} is shown both announced-target decisions"
        );
        assert_eq!(
            order_statements(points, opportunity_candidates(opportunity)),
            vec![(true, stated.clone())],
            "{player:?} is shown the order once"
        );
        responders.push(player);
        act(
            &mut runner,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        );
    }
    assert_eq!(responders, [P1, P2, P3]);
    let taken = runner.state();
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(lives(taken), [60, 0, 0, 0]);
}

/// CR 613.1b + CR 800.4a: P2's Confiscate ("Enchant permanent / You control enchanted
/// permanent.") on P1's Energy Field ("Prevent all damage that would be dealt to you by sources you
/// don't control." / "When a card is put into your graveyard from anywhere, sacrifice this
/// enchantment.") makes the Field protect P2 until P2 leaves, when the control effect ends and the
/// Field protects P1 again. So Spiteful Prankster stays on P2 while Blood Artist drains the others
/// and P2, then moves to P1 while Blood Artist drains P1: with the record aimed at P2, every
/// repetition takes exactly 1, 59; aimed at P1 or P3, the first repetition takes 2 there, 57.
#[test]
fn a_zero_that_moves_when_its_controller_leaves_follows_it() {
    let Some(db) = shared_card_db() else { return };
    for (aim, frame, count, own, end) in [
        (P2, [21, 20, 19, 20], 59, 19, [80, 0, 0, 0]),
        (P1, [21, 18, 20, 20], 57, 9, [78, 0, 0, 0]),
        (P3, [21, 20, 20, 18], 57, 9, [78, 0, 0, 0]),
    ] {
        let mut runner = four_seat_altar_offer(
            db,
            &["Blood Artist", "Spiteful Prankster"],
            &[(P1, "Energy Field")],
            Some((P2, "Confiscate")),
            &[],
            aim,
        );
        let field = runner
            .state()
            .objects
            .values()
            .find(|object| object.name == "Energy Field")
            .expect("Energy Field is on the battlefield");
        assert_eq!(
            (field.owner, field.controller),
            (P1, P2),
            "aim {aim:?}: Confiscate gives P2 the Field"
        );
        assert_suggestion_wins(
            &mut runner,
            &format!("Confiscate, aim {aim:?}"),
            2,
            frame,
            count,
            Some(engine::analysis::decision_template::RepetitionBound::Measured),
            own,
            end,
        );
    }
}

/// CR 117.4 + CR 616.1: with P1's Energy Field ("Prevent all damage that would be dealt to you by
/// sources you don't control.") and P2's Fiendish Duo ("If a source would deal damage to an
/// opponent, it deals double that damage to that player instead.") both applying to Spiteful
/// Prankster's damage to P1, the record holds P1's choice of which applies first; a repetition
/// whose Prankster does not hit P1 with both still applying never asks it. Either order deals 0,
/// so Prankster stays on P1 while Blood Artist drains P2, P3 and P1, every repetition taking
/// exactly 1: 59.
#[test]
fn a_recorded_order_a_repetition_never_asks_does_not_stop_it() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = four_seat_altar_offer(
        db,
        &["Blood Artist", "Spiteful Prankster"],
        &[(P1, "Energy Field"), (P2, "Fiendish Duo")],
        None,
        &[],
        P1,
    );
    assert_suggestion_wins(
        &mut runner,
        "Energy Field under P1, Fiendish Duo under P2",
        2,
        [21, 19, 20, 20],
        59,
        Some(engine::analysis::decision_template::RepetitionBound::Measured),
        19,
        [80, 0, 0, 0],
    );
}

/// CR 603.3b + CR 704.5a + CR 104.2a: with no negator, P1 at 1 life and the record aimed at P2 at
/// 18, Blood Artist ("Whenever this creature or another creature dies, target player loses 1 life
/// and you gain 1 life.") and Spiteful Prankster ("Whenever another creature dies, this creature
/// deals 1 damage to target player or planeswalker.") trigger on one death and go on the stack
/// together, so in repetition 2 Prankster's 1 kills P1 while Blood Artist drains P2, which leaves
/// in repetition 10 as Blood Artist turns to P3. P3 then takes 1 there and 2 a repetition until
/// Prankster's 1 in repetition 20 ends the game, Blood Artist having resolved 19 times: 20.
#[test]
fn a_segment_its_seat_leaves_before_the_slot_resolves_there_is_dropped() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = four_seat_altar_offer(
        db,
        &["Blood Artist", "Spiteful Prankster"],
        &[],
        None,
        &[(P1, 1)],
        P2,
    );
    let offered = runner.state().clone();
    assert_eq!(
        (offered.stack.len(), lives(&offered)),
        (2, vec![21, 1, 18, 20]),
        "the triggers stand at the offer frame"
    );
    let WaitingFor::LoopShortcut {
        schema,
        predicted_winner,
        declaration,
        ..
    } = &offered.waiting_for
    else {
        panic!("no offer: {:?}", latest_verdict(&offered));
    };
    assert_eq!(
        (
            &schema.iteration_count,
            schema.repetition_bound,
            *predicted_winner
        ),
        (
            &IterationCount::Fixed(20),
            engine::analysis::decision_template::RepetitionBound::Measured,
            Some(P0)
        )
    );
    assert_eq!(
        declaration.as_ref().map(|own| own.replay.clone()),
        Some(ReplayMode::Scheduled {
            count: IterationCount::Fixed(9)
        })
    );
    assert_eq!(
        schema
            .suggested_declaration
            .as_ref()
            .map(|suggestion| suggestion.replay.clone()),
        Some(ReplayMode::Scheduled {
            count: IterationCount::Fixed(20)
        })
    );
    let events = take_suggestion(&mut runner);
    let taken = runner.state();
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::GameOver { .. }))
            .count(),
        1
    );
    assert_eq!(
        (lives(taken), eliminated(taken)),
        (vec![40, 0, 0, 0], vec![P1, P2, P3])
    );
}

fn in_a_best_of_three(runner: &mut GameRunner) {
    runner.state_mut().set_match_config(MatchConfig {
        match_type: MatchType::Bo3,
        loop_detection: LoopDetectionMode::Interactive,
    });
}

/// CR 704.5a + CR 104.2a + CR 100.4: in a best-of-three, the Altar period taken as many times as
/// P1 has life ends the game with its last repetition, and the players go on to sideboard.
#[test]
fn an_altar_period_taken_to_lethal_in_a_best_of_three_reaches_sideboarding() {
    let Some(db) = shared_card_db() else { return };
    for payoff in ["Zulaport Cutthroat", "Blood Artist"] {
        let (mut runner, altar, gravecrawler) = altar_board(Some(payoff), db);
        in_a_best_of_three(&mut runner);
        drain_to_offer(&mut runner, altar, gravecrawler, &[P1]);
        let l = runner.state().players[1].life as u32;
        bounded_recorded_offer(runner.state(), l);

        let events = take(&mut runner, l);
        let state = runner.state();
        assert_eq!(
            state.game_end,
            Some(GameEnd {
                winner: Some(P0),
                cause: GameEndCause::Rules,
            }),
            "{payoff}"
        );
        assert_eq!(eliminated(state), [P1], "{payoff}");
        assert_eq!(
            events
                .iter()
                .filter(|event| **event == GameEvent::GameOver { winner: Some(P0) })
                .count(),
            1,
            "{payoff}"
        );
        assert_eq!(state.match_phase, MatchPhase::BetweenGames, "{payoff}");
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::BetweenGamesSideboard {
                    player: P0,
                    game_number: 2,
                    ..
                }
            ),
            "{payoff}: {:?}",
            state.waiting_for
        );
    }
}

/// CR 104.2a + CR 733.2a: a period whose second repetition ends a best-of-three game is counted to
/// that ending with P0 its winner, as in a single game; with one more life it is counted to three.
#[test]
fn a_period_whose_replay_ends_a_best_of_three_game_is_counted_to_its_ending() {
    let Some(db) = shared_card_db() else { return };
    let one_cycle_from = |p1_life: i32| {
        let (mut runner, altar, gravecrawler) =
            altar_board_at("Zulaport Cutthroat", &[20, p1_life], db);
        in_a_best_of_three(&mut runner);
        let score = |action: &GameAction| {
            2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
        };
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        runner
    };

    let counted = |p1_life: i32| {
        let runner = one_cycle_from(p1_life);
        let WaitingFor::LoopShortcut {
            schema,
            predicted_winner,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("an offer, got {:?}", runner.state().waiting_for);
        };
        (
            lives(runner.state()),
            schema.iteration_count.clone(),
            *predicted_winner,
        )
    };
    assert_eq!(
        counted(3),
        (vec![21, 2], IterationCount::Fixed(2), Some(P0))
    );
    assert_eq!(
        counted(4),
        (vec![21, 3], IterationCount::Fixed(3), Some(P0))
    );
}

/// `state` reloaded through the persisted codec the WASM restore and server persistence use, then
/// through bare `GameState` serde.
pub(super) fn reload_both(state: &GameState) -> [Result<GameState, String>; 2] {
    let saved = serde_json::to_value(PersistedGameState::capture(state.clone())).expect("saves");
    let persisted = serde_json::from_value::<PersistedGameState>(saved)
        .map_err(|error| error.to_string())
        .and_then(|saved| saved.into_game_state().map_err(|error| error.to_string()));
    let bare = serde_json::from_value::<GameState>(serde_json::to_value(state).expect("saves"))
        .map_err(|error| error.to_string());
    [persisted, bare]
}

/// `state` reloaded through both ingresses, each asserted to restore the same decision.
pub(super) fn reloaded(state: &GameState) -> [GameState; 2] {
    reload_both(state).map(|restored| {
        let restored = restored.expect("an engine-minted state reloads");
        assert_eq!(restored.waiting_for, state.waiting_for);
        restored
    })
}

/// `state` bound to an interaction session, and the interaction it publishes to P0.
pub(super) fn published_to_p0(state: &GameState) -> (GameState, ViewerInteraction) {
    let mut bound = state.clone();
    bind_interaction_authority(&mut bound, InteractionSessionId("shortcut".into()))
        .expect("valid interaction authority binding");
    let filtered = filter_state_for_viewer(&bound, P0);
    let view = derive_viewer_interaction(&bound, &filtered, P0);
    (bound, view)
}

/// The opportunity among `view`'s that is a shortcut schema, and its points.
pub(super) fn shortcut_schema(
    view: &ViewerInteraction,
) -> Option<(&InteractionOpportunity, &[InteractionShortcutPoint])> {
    view.opportunities
        .iter()
        .find_map(|opportunity| match &opportunity.response {
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Shortcut { points, .. },
                ..
            } => Some((opportunity, points.as_slice())),
            _ => None,
        })
}

/// The Altar–Zulaport board standing on its bounded recorded-period offer, which carries its period.
fn bounded_recorded_offer_with_period(db: &CardDatabase) -> GameState {
    let (mut runner, altar, gravecrawler) = altar_board(Some("Zulaport Cutthroat"), db);
    drain_to_offer(&mut runner, altar, gravecrawler, &[P1]);
    let offered = runner.state().clone();
    bounded_recorded_offer(&offered, offered.players[1].life as u32);
    let WaitingFor::LoopShortcut { period, .. } = &offered.waiting_for else {
        unreachable!("asserted above")
    };
    assert!(!period.is_empty(), "the bounded offer carries its period");
    offered
}

/// `state` after the standing offer is declared at `count`, asserted to carry the offer's period
/// onto the proposal.
fn proposed(state: GameState, count: u32) -> GameState {
    let mut runner = GameRunner::from_state(state);
    act(
        &mut runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    );
    let WaitingFor::RespondToShortcut { proposal, .. } = &runner.state().waiting_for else {
        panic!("no proposal: {:?}", runner.state().waiting_for);
    };
    assert!(
        !proposal.period.is_empty(),
        "the proposal carries the period"
    );
    runner.state().clone()
}

/// CR 733.2a + CR 733.2c: a bounded recorded-period offer and the proposal declared against it
/// survive a save and reload, and the take after both reloads is the take without them.
#[test]
fn a_bounded_recorded_offer_and_its_proposal_survive_a_reload() {
    let Some(db) = shared_card_db() else { return };
    let offered = bounded_recorded_offer_with_period(db);
    let l = offered.players[1].life as u32;
    let expected = serde_json::to_value(taken(&offered, 3)).expect("saves");

    for offer in reloaded(&offered) {
        bounded_recorded_offer(&offer, l);
        for proposal in reloaded(&proposed(offer, 3)) {
            let mut runner = GameRunner::from_state(proposal);
            accept(&mut runner);
            assert_eq!(
                serde_json::to_value(runner.state()).expect("saves"),
                expected
            );
        }
    }
}

/// `state` reloaded through both ingresses with `"road": stamp` spliced into the `waiting_for`
/// carrier at the JSON pointer `carrier`, once per ingress.
fn reload_with_road(
    state: &GameState,
    carrier: &str,
    stamp: Option<&str>,
) -> [Result<GameState, String>; 2] {
    fn splice(value: &mut serde_json::Value, carrier: &str, stamp: &str) -> usize {
        let here = value
            .get_mut("waiting_for")
            .and_then(|waiting_for| waiting_for.pointer_mut(carrier))
            .and_then(serde_json::Value::as_object_mut)
            .map(|carrier| carrier.insert("road".to_string(), stamp.into()))
            .is_some();
        usize::from(here)
            + match value {
                serde_json::Value::Object(object) => object
                    .values_mut()
                    .map(|child| splice(child, carrier, stamp))
                    .sum(),
                serde_json::Value::Array(array) => array
                    .iter_mut()
                    .map(|child| splice(child, carrier, stamp))
                    .sum(),
                _ => 0,
            }
    }
    let mut persisted =
        serde_json::to_value(PersistedGameState::capture(state.clone())).expect("saves");
    let mut bare = serde_json::to_value(state).expect("saves");
    if let Some(stamp) = stamp {
        for saved in [&mut persisted, &mut bare] {
            assert_eq!(
                splice(saved, carrier, stamp),
                1,
                "reach: one {carrier} carrier"
            );
        }
    }
    let persisted = serde_json::from_value::<PersistedGameState>(persisted)
        .map_err(|error| error.to_string())
        .and_then(|saved| saved.into_game_state().map_err(|error| error.to_string()));
    let bare = serde_json::from_value::<GameState>(bare).map_err(|error| error.to_string());
    [persisted, bare]
}

/// CR 733.2a: a saved offer or proposal carrying a `road` key decodes as the unspliced one, and
/// the spliced proposal's take is the take of the offer's period.
#[test]
fn a_saved_offer_or_proposal_carrying_a_road_loads_and_takes_its_period() {
    let Some(db) = shared_card_db() else { return };
    let offered = bounded_recorded_offer_with_period(db);
    let expected = serde_json::to_value(taken(&offered, 3)).expect("saves");
    let proposal = proposed(offered.clone(), 3);
    for stamp in [Some("Ring"), Some("RecordedPeriod"), None] {
        for (state, carrier) in [(&offered, "/data"), (&proposal, "/data/proposal")] {
            for restored in reload_with_road(state, carrier, stamp) {
                let restored =
                    restored.unwrap_or_else(|error| panic!("[{stamp:?} {carrier}] {error}"));
                assert_eq!(
                    restored.waiting_for, state.waiting_for,
                    "[{stamp:?} {carrier}]"
                );
                if matches!(restored.waiting_for, WaitingFor::RespondToShortcut { .. }) {
                    let mut runner = GameRunner::from_state(restored);
                    accept(&mut runner);
                    assert_eq!(
                        serde_json::to_value(runner.state()).expect("saves"),
                        expected,
                        "[{stamp:?}]"
                    );
                }
            }
        }
    }
}

/// Whether `seat` has a play in the trace at `state`.
fn plays_in_trace(state: &GameState, seat: PlayerId) -> bool {
    play_trace_view(state).is_some_and(|view| {
        view.entries
            .iter()
            .any(|entry| entry.seat == seat && matches!(entry.kind, EntryKind::Play { .. }))
    })
}

/// CR 733.2a: a proposal refused when it is taken is declined, so the proposer's plays leave the
/// trace. The Altar–Zulaport proposal, its count raised past what a take may drive after the
/// declaration, is refused once P1 accepts.
#[test]
fn a_proposal_refused_at_its_take_leaves_the_proposers_plays_out_of_the_trace() {
    let Some(db) = shared_card_db() else { return };
    let mut proposal = proposed(bounded_recorded_offer_with_period(db), 3);
    assert!(
        plays_in_trace(&proposal, P0),
        "reach: P0's plays made the period"
    );
    let WaitingFor::RespondToShortcut {
        proposal: shortcut, ..
    } = &mut proposal.waiting_for
    else {
        unreachable!("`proposed` asserted the proposal")
    };
    shortcut.count = IterationCount::Fixed(u32::MAX);
    let before = lives(&proposal);
    let mut runner = GameRunner::from_state(proposal);
    accept(&mut runner);
    let state = runner.state();
    assert_eq!(lives(state), before, "reach: the take is refused");
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(!plays_in_trace(state, P0));
}

/// CR 704.5a + CR 800.4a + CR 104.2a: on four seats the Zulaport drain drops P1 and P2 together at
/// the repetition both reach 0, and P3 at its own; a take stops at exactly what it declared. Each
/// repetition casts Gravecrawler from the graveyard (Walking Corpse is the Zombie) and sacrifices
/// it to Phyrexian Altar, and Zulaport Cutthroat makes each opponent lose 1: from [5, 5, 7] P1 and
/// P2 leave in repetition 5 of six, which the take's record elides but for their departures.
#[test]
fn an_altar_zulaport_period_on_four_seats_drops_each_seat_at_its_crossing() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) =
        altar_board_at("Zulaport Cutthroat", &[20, 6, 6, 8], db);
    drain_to_offer(&mut runner, altar, gravecrawler, &[P1, P2, P3]);
    let offered = runner.state().clone();
    bounded_recorded_offer(&offered, 7);
    assert_eq!(lives(&offered)[1..], [5, 5, 7]);

    let mut runner = GameRunner::from_state(offered.clone());
    let result = take_recorded(runner.state_mut(), 6);
    let events = &result.events;
    let six = runner.state();
    assert_eq!(eliminated(six), [P1, P2]);
    assert_eq!(six.players[3].life, 1);
    assert_eq!(six.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(eliminations(events), [P1, P2]);
    let loss_text = " loses the game: life total at 0 or less";
    let logged = resolve_log_entries(events, &offered, six);
    let loss_seats = |entries: &[engine::types::log::GameLogEntry]| {
        let mut seats = entries
            .iter()
            .filter_map(|entry| match entry.segments.as_slice() {
                [LogSegment::PlayerName { player_id, .. }, LogSegment::Text(text)]
                    if text == loss_text =>
                {
                    Some(*player_id)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        seats.sort_unstable();
        seats
    };
    assert_eq!(loss_seats(&logged), [P1, P2]);
    assert_eq!(loss_seats(&result.log_entries), [P1, P2]);
    assert!(result.log_entries.iter().all(|entry| {
        !entry
            .segments
            .iter()
            .any(|segment| matches!(segment, LogSegment::Text(text) if text == " is eliminated"))
    }));
    assert_eq!(markers(events), [(P0, 1), (P0, 6)]);
    let sixth = events
        .iter()
        .position(|event| {
            *event
                == GameEvent::ShortcutRepetition {
                    controller: P0,
                    repetition: 6,
                }
        })
        .expect("marker 6");
    for seat in [P1, P2] {
        for departure in [
            GameEvent::PlayerLost {
                player_id: seat,
                reasons: BTreeSet::from([LossReason::LifeTotal]),
            },
            GameEvent::PlayerEliminated { player_id: seat },
        ] {
            assert!(
                events[..sixth].contains(&departure),
                "{departure:?} before marker 6"
            );
        }
    }
    let line = |wanted: &str| {
        result
            .log_entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry
                    .segments
                    .iter()
                    .any(|segment| matches!(segment, LogSegment::Text(text) if text == wanted))
            })
            .map(|(index, entry)| (index, entry.segments.last().cloned()))
            .collect::<Vec<_>>()
    };
    let loss_lines = line(loss_text);
    let marker_lines = line(" repeats the loop — repetition ");
    assert_eq!(loss_lines.len(), 2);
    assert_eq!(
        marker_lines
            .iter()
            .map(|(_, last)| last.clone())
            .collect::<Vec<_>>(),
        [Some(LogSegment::Number(1)), Some(LogSegment::Number(6))]
    );
    assert!(loss_lines
        .iter()
        .all(|(index, _)| *index < marker_lines[1].0));

    let seven = taken(&offered, 7);
    assert_eq!(seven.waiting_for, WaitingFor::GameOver { winner: Some(P0) });

    assert_declaration_refused(&offered, 8);
}

/// CR 733.2c + CR 800.4a: a take whose record no longer predicts P1's departure performs the
/// repetitions before it and stops there, rather than commit a departure it did not predict.
#[test]
fn a_replay_take_stops_before_a_departure_its_signature_did_not_predict() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board_at("Zulaport Cutthroat", &[20, 7, 9], db);
    drain_to_offer(&mut runner, altar, gravecrawler, &[P1, P2]);
    bounded_recorded_offer(runner.state(), 8);
    let p2 = runner.state().players[2].life;
    let (recorded, state) =
        crate::loop_shortcut::take_with_edited_departures(runner.state(), |entries| {
            entries.retain(|entry| entry["seats"] != serde_json::json!([1]));
        });
    assert!(
        recorded.iter().any(|(_, seats)| *seats == [P1]),
        "reach: the record predicted P1's departure: {recorded:?}"
    );
    assert!(
        state.players[2].life < p2,
        "reach: the take performed repetitions"
    );
    assert!(eliminated(&state).is_empty());
    assert_eq!(lives(&state)[1..], [1, p2 - 5]);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

/// Marvin, Murderous Mimic, Pili-Pala, Grove of the Burnwillows, Tainted Remedy, a Mountain and,
/// when `revolt`, Nature's Revolt, under P0 on `lives.len()` seats at `lives`, with ten Mountains
/// in every library; Marvin and the Mountain.
fn grove_board(lives: &[i32], revolt: bool, db: &CardDatabase) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(lives.len() as u8, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for (seat, life) in lives.iter().enumerate() {
        scenario.with_life(PlayerId(seat as u8), *life);
    }
    let marvin = scenario.add_real_card(P0, "Marvin, Murderous Mimic", Zone::Battlefield, db);
    let pili_pala = scenario.add_real_card(P0, "Pili-Pala", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grove of the Burnwillows", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Tainted Remedy", Zone::Battlefield, db);
    if revolt {
        scenario.add_real_card(P0, "Nature's Revolt", Zone::Battlefield, db);
    }
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    for seat in 0..lives.len() {
        for _ in 0..10 {
            scenario.add_real_card(PlayerId(seat as u8), "Mountain", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    // CR 302.6 + CR 107.6: Marvin and Pili-Pala have been under P0's control since P0's turn began.
    let turn = runner.state().turn_number;
    for creature in [marvin, pili_pala] {
        let object = runner
            .state_mut()
            .objects
            .get_mut(&creature)
            .expect("on the battlefield");
        object.summoning_sick = false;
        object.entered_battlefield_turn = Some(turn.saturating_sub(1));
    }
    (runner, marvin, mountain)
}

/// The index of `source`'s activated ability whose text contains `text`.
fn described(state: &GameState, source: ObjectId, text: &str) -> Option<usize> {
    state.objects[&source]
        .abilities
        .iter()
        .position(|a| a.description.as_deref().is_some_and(|d| d.contains(text)))
}

/// Floats the Mountain's {R}, then activates Marvin's Grove ability and its Pili-Pala ability, up
/// to three cycles, until the engine offers the loop; each seat in `drained` loses exactly 1 life
/// per Grove activation.
fn grove_to_offer(
    runner: &mut GameRunner,
    marvin: ObjectId,
    mountain: ObjectId,
    drained: &[PlayerId],
) {
    let score = chooses_color(ManaType::Red);
    let index = ability(runner.state(), mountain, true);
    activate(runner, mountain, index);
    settle(runner, &score);
    let tap =
        described(runner.state(), marvin, "Add {R} or {G}").expect("reach: the Grove ability");
    let untap =
        described(runner.state(), marvin, "{2}, {Q}").expect("reach: the Pili-Pala ability");
    for cycle in 0..3 {
        let before = lives(runner.state());
        activate(runner, marvin, tap);
        settle(runner, &score);
        let after = lives(runner.state());
        for seat in drained {
            let seat = usize::from(seat.0);
            assert_eq!(after[seat], before[seat] - 1, "reach: cycle {cycle}");
        }
        if is_offer(runner.state()) {
            return;
        }
        activate(runner, marvin, untap);
        settle(runner, &score);
        if is_offer(runner.state()) {
            return;
        }
    }
}

/// CR 605.1a + CR 605.3b + CR 614.1a + CR 704.5a: with Nature's Revolt making Grove of the
/// Burnwillows a creature (CR 613.1d), Marvin, Murderous Mimic has its "{T}: Add {R} or {G}. Each
/// opponent gains 1 life." and Pili-Pala's "{2}, {Q}: Add one mana of any color." (CR 613.1f), and
/// Tainted Remedy turns each gain into a loss: a period of mana abilities alone is offered as many
/// repetitions as P1 has life, and a take performs the count it declares.
#[test]
fn a_grove_marvin_period_is_offered_a_bounded_shortcut_and_taken() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, marvin, mountain) = grove_board(&[20, 20], true, db);
    grove_to_offer(&mut runner, marvin, mountain, &[P1]);
    let offered = runner.state().clone();
    let life = offered.players[1].life;
    let l = life as u32;
    bounded_recorded_offer(&offered, l);
    assert!(offered.stack.is_empty());

    let three = taken(&offered, 3);
    assert_eq!(three.players[1].life, life - 3);
    assert_eq!(three.waiting_for, WaitingFor::Priority { player: P0 });

    let all = taken(&offered, l);
    assert_eq!(all.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(eliminated(&all), [P1]);

    assert_declaration_refused(&offered, l + 1);

    let (mut runner, marvin, mountain) = grove_board(&[20, 7, 9], true, db);
    grove_to_offer(&mut runner, marvin, mountain, &[P1, P2]);
    let offered = runner.state().clone();
    bounded_recorded_offer(&offered, 8);
    assert_eq!(eliminated(&taken(&offered, 6)), [P1]);
    assert_eq!(
        taken(&offered, 8).waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
}

/// CR 613.1f: without Nature's Revolt the Grove is no creature, so Marvin has only Pili-Pala's
/// ability, no cycle exists, and nothing is offered.
#[test]
fn a_grove_marvin_board_without_natures_revolt_has_no_cycle() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, marvin, mountain) = grove_board(&[20, 20], false, db);
    let index = ability(runner.state(), mountain, true);
    activate(&mut runner, mountain, index);
    settle(&mut runner, &chooses_color(ManaType::Red));
    assert!(
        described(runner.state(), marvin, "{2}, {Q}").is_some(),
        "reach: Marvin reads Pili-Pala"
    );
    assert_eq!(described(runner.state(), marvin, "Add {R} or {G}"), None);
    assert!(!is_offer(runner.state()));
}

/// CR 733.2a: the Grove period asks Marvin for a mana color twice, once for the Grove's "{T}: Add
/// {R} or {G}. Each opponent gains 1 life." and once for Pili-Pala's "{2}, {Q}: Add one mana of
/// any color."; each is published to P0 as its own fixed point, and the response declares both and
/// is taken, Tainted Remedy turning each of the three gains into a loss of 1.
#[test]
fn a_repeated_mana_color_period_is_published_and_taken_at_the_interaction_ingress() {
    const COUNT: u32 = 3;
    let Some(db) = shared_card_db() else { return };
    let (mut runner, marvin, mountain) = grove_board(&[20, 20], true, db);
    grove_to_offer(&mut runner, marvin, mountain, &[P1]);
    let offer = runner.state().clone();
    let WaitingFor::LoopShortcut { period, .. } = &offer.waiting_for else {
        panic!("no offer: {:?}", latest_verdict(&offer));
    };
    let colors: Vec<&PinnedDecision> = period
        .choices()
        .iter()
        .filter(|pin| matches!(pin, PinnedDecision::ManaColor { .. }))
        .collect();
    let [first, second] = colors.as_slice() else {
        panic!("reach: the period chose a mana color twice; {colors:?}");
    };
    assert_eq!(first.slot().source, second.slot().source, "reach");
    assert_eq!(
        (first.slot().index, second.slot().index),
        (0, 1),
        "reach: each choice is its own occurrence on that source"
    );

    let (bound, view) = published_to_p0(&offer);
    let (opportunity, points) =
        shortcut_schema(&view).expect("the offer is published as a shortcut schema");
    assert_eq!(points.len(), colors.len());
    for point in points {
        assert!(
            point.kind == InteractionShortcutPointKind::ManaColor
                && point.read_only
                && point.candidate_ids.len() == 1,
            "each occurrence is a fixed point with its recorded color; got {point:?}"
        );
    }

    let submission = InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Shortcut {
            decision: InteractionShortcutDecision::Fixed { iterations: COUNT },
            pins: Vec::new(),
        },
    };
    let template = match resolve_interaction_response(&bound, P0, &submission) {
        Ok(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(COUNT),
            template: Some(template),
        }) => template,
        other => panic!(
            "the response mints a declaration of {COUNT}; got {:?}",
            other.map_err(|error| error.code)
        ),
    };
    for color in &colors {
        assert!(
            template.decisions.contains(color),
            "the declaration carries each recorded color"
        );
    }

    let mut declared = bound.clone();
    assert!(
        submit_interaction(&mut declared, P0, submission).is_ok(),
        "the response is accepted"
    );
    assert!(
        matches!(declared.waiting_for, WaitingFor::RespondToShortcut { .. }),
        "the declaration opens the response window; got {}",
        declared.waiting_for.variant_name()
    );
    let mut runner = GameRunner::from_state(declared);
    accept(&mut runner);
    let taken = runner.state();
    assert_eq!(taken.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(taken.players[1].life, offer.players[1].life - COUNT as i32);
}

/// P0's precombat main with `name` on P0's battlefield.
fn board_with(name: &str, db: &CardDatabase) -> GameState {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 10]);
    scenario.with_library_top(P1, &["Island"; 10]);
    scenario.add_real_card(P0, name, Zone::Battlefield, db);
    scenario.build().state().clone()
}

/// P1's upkeep with Paradox Haze enchanting P1, its trigger fired; or with Grizzly Bears on P0's
/// battlefield instead.
fn haze_upkeep(haze: bool, db: &CardDatabase) -> GameState {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 10]);
    scenario.with_library_top(P1, &["Island"; 10]);
    if !haze {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    if haze {
        let aura = place(runner.state_mut(), P0, "Paradox Haze", db);
        assert_eq!(attach_to_player(runner.state_mut(), aura, P1), None);
    }
    runner.advance_to_upkeep();
    runner.state().clone()
}

/// CR 733.2a: a once-each-turn trigger's limit reads the grown fired-trigger ledger, so the
/// history cover refuses it beside Chance-Met Elves and admits it beside a vanilla creature.
#[test]
fn the_history_cover_refuses_a_grown_once_each_turn_ledger_a_live_trigger_reads() {
    let db = shared_card_db().expect("card db");
    let elves = board_with("Chance-Met Elves", db);
    let source = elves
        .battlefield
        .iter()
        .find(|id| elves.objects[id].name == "Chance-Met Elves")
        .expect("the Elves");
    let key = active_trigger_definitions(&elves, &elves.objects[source])
        .next()
        .expect("the Elves' trigger")
        .definition_ref;
    let mut fired = elves.clone();
    assert!(fired.triggers_fired_this_turn.insert(key.clone()));
    let bears = board_with("Grizzly Bears", db);
    let mut bears_fired = bears.clone();
    bears_fired.triggers_fired_this_turn.insert(key);

    assert!(
        !loop_states_equal_modulo_resources(&elves, &fired),
        "reach: the comparand refuses the grown ledger"
    );
    assert!(history_covers_for_tests(&bears, &bears_fired));
    assert!(!history_covers_for_tests(&elves, &fired));
}

/// CR 733.2a: Paradox Haze's first-upkeep limit reads the fire-count ledger its own upkeep firing
/// grew, so the history cover refuses that growth and admits it beside Grizzly Bears.
#[test]
fn the_history_cover_refuses_a_grown_fire_count_a_live_trigger_reads() {
    let db = shared_card_db().expect("card db");
    let fired = haze_upkeep(true, db);
    assert_eq!(
        fired.trigger_fire_counts_this_turn.len(),
        1,
        "reach: Haze fired"
    );
    let key = fired
        .trigger_fire_counts_this_turn
        .keys()
        .next()
        .expect("Haze's count")
        .clone();
    let mut unfired = fired.clone();
    unfired.trigger_fire_counts_this_turn.clear();
    let bears = haze_upkeep(false, db);
    let mut bears_counted = bears.clone();
    bears_counted.trigger_fire_counts_this_turn.insert(key, 1);

    assert!(
        !loop_states_equal_modulo_resources(&unfired, &fired),
        "reach: the comparand refuses the grown count"
    );
    assert!(history_covers_for_tests(&bears, &bears_counted));
    assert!(!history_covers_for_tests(&unfired, &fired));
}

/// P0's precombat main with Hellkite Charger, `mountains` Mountains, Bear Umbra on the Charger when
/// `umbra`, and `others` on P0's battlefield; P1 at 200 life.
fn charger_board(
    mountains: usize,
    umbra: bool,
    others: &[&str],
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> (GameRunner, ObjectId) {
    charger_board_on(2, mountains, umbra, others, mode, db)
}

/// `charger_board` on `seats` seats, every opponent at 200 life.
fn charger_board_on(
    seats: u8,
    mountains: usize,
    umbra: bool,
    others: &[&str],
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in (0..seats).map(PlayerId) {
        if seat != P0 {
            scenario.with_life(seat, 200);
        }
        scenario.with_library_top(seat, &["Island"; 25]);
    }
    let charger = scenario.add_real_card(P0, "Hellkite Charger", Zone::Battlefield, db);
    for _ in 0..mountains {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    for name in others {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    if umbra {
        let aura = place(runner.state_mut(), P0, "Bear Umbra", db);
        attach_to(runner.state_mut(), aura, charger);
    }
    (runner, charger)
}

/// Hellkite Charger's period: attack with the Charger while `attacks` holds, order the paying
/// trigger to resolve last, pay {5}{R}{R}, and pass every priority.
fn charger_step(runner: &mut GameRunner, charger: ObjectId, attacks: bool) {
    let action = charger_action(runner.state(), charger, attacks);
    act(runner, action);
}

/// The Charger drive's next action at `state`.
fn charger_action(state: &GameState, charger: ObjectId, attacks: bool) -> GameAction {
    match &state.waiting_for {
        WaitingFor::OrderTriggers { triggers, .. } => {
            let mut order: Vec<usize> = (0..triggers.len()).collect();
            order.sort_by_key(|&at| !triggers[at].description.contains("pay"));
            GameAction::OrderTriggers { order }
        }
        WaitingFor::OptionalEffectChoice { .. } => {
            GameAction::DecideOptionalEffect { accept: true }
        }
        WaitingFor::DeclareAttackers { player, .. } if *player == P0 && attacks => {
            GameAction::DeclareAttackers {
                attacks: vec![(charger, AttackTarget::Player(P1))],
                bands: vec![],
            }
        }
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        WaitingFor::ManaPayment { .. } | WaitingFor::Priority { .. } => GameAction::PassPriority,
        other => panic!("the Charger drive has no answer to {other:?}"),
    }
}

/// Drives Hellkite Charger's period until `until` holds.
fn charger_until(
    runner: &mut GameRunner,
    charger: ObjectId,
    attacks: impl Fn(&GameState) -> bool,
    until: impl Fn(&GameState) -> bool,
) {
    for _ in 0..4000 {
        if until(runner.state()) {
            return;
        }
        let attacking = attacks(runner.state());
        charger_step(runner, charger, attacking);
    }
    panic!("the Charger drive did not reach its stop");
}

fn carried(state: &GameState) -> Vec<engine::game::CarriedView> {
    play_trace_view(state).map_or_else(Vec::new, |view| view.carried)
}

fn combats_begun(state: &GameState) -> u32 {
    state.steps_started_this_turn.count(Phase::BeginCombat)
}

/// CR 500.8: carrying a period costs one append per live carried span per recorded entry, with no
/// board scan, whatever else is on the battlefield; Engine B runs once for an unchanged face set.
#[test]
fn a_carried_combat_span_costs_one_append_per_entry_and_no_board_scan() {
    let db = shared_card_db().expect("card db");
    let mut runs = Vec::new();
    for bears in [0, 3] {
        let others = vec!["Grizzly Bears"; bears];
        let start = play_trace_counters();
        let (mut runner, charger) =
            charger_board(7, true, &others, LoopDetectionMode::Interactive, db);
        charger_until(
            &mut runner,
            charger,
            |_| true,
            |state| {
                combats_begun(state) == 2
                    && matches!(state.waiting_for, WaitingFor::OrderTriggers { .. })
            },
        );
        let live = carried(runner.state());
        assert_eq!(live.len(), 1, "reach: the Charger's span is carried");
        let before = play_trace_counters();
        charger_step(&mut runner, charger, true);
        let entry = play_trace_counters().since(before);
        let drive = play_trace_counters().since(start);
        runs.push((
            entry.carry_appends,
            entry.face_set_scans,
            drive.engine_b_rebuilds,
        ));
        assert!(
            drive.step_end_lookups > 0,
            "reach: step ends looked nodes up"
        );
    }
    assert_eq!(runs, [(1, 0, 1), (1, 0, 1)]);
}

/// CR 500.8: a combat span ends with its turn.
#[test]
fn a_carried_combat_span_does_not_outlive_its_turn() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger) = charger_board(7, true, &[], LoopDetectionMode::Interactive, db);
    charger_until(
        &mut runner,
        charger,
        |state| combats_begun(state) == 1,
        |state| state.phase == Phase::End && state.active_player == P0,
    );
    assert_eq!(
        carried(runner.state())
            .iter()
            .map(|span| span.reach)
            .collect::<Vec<_>>(),
        [PeriodReach::Combat],
        "reach: the span runs to the turn's end"
    );
    charger_until(
        &mut runner,
        charger,
        |_| false,
        |state| {
            state.active_player == P1 && matches!(state.waiting_for, WaitingFor::Priority { .. })
        },
    );
    assert_eq!(carried(runner.state()), []);
}

/// CR 500.7: an extra-turn span ends when another player's turn begins.
#[test]
fn a_carried_extra_turn_span_does_not_outlive_its_controllers_turn() {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 10]);
    scenario.with_library_top(P1, &["Island"; 10]);
    let sieve = scenario.add_real_card(P0, "Time Sieve", Zone::Battlefield, db);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let index = ability(runner.state(), sieve, false);
    activate(&mut runner, sieve, index);
    let pass_until = |runner: &mut GameRunner, until: &dyn Fn(&GameState) -> bool| {
        for _ in 0..2000 {
            if until(runner.state()) {
                return;
            }
            let action = match &runner.state().waiting_for {
                WaitingFor::PayCost { choices, count, .. } => GameAction::SelectCards {
                    cards: choices
                        .iter()
                        .copied()
                        .filter(|&id| id != sieve)
                        .take(*count)
                        .collect(),
                },
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                other => panic!("no answer to {other:?}"),
            };
            act(runner, action);
        }
        panic!("the drive did not reach its stop");
    };
    let turn = runner.state().turn_number;
    pass_until(&mut runner, &|state| {
        state.turn_number == turn + 1
            && state.phase == Phase::Upkeep
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach: the extra turn is P0's"
    );
    assert_eq!(
        carried(runner.state())
            .iter()
            .map(|span| span.reach)
            .collect::<Vec<_>>(),
        [PeriodReach::ExtraTurn],
        "reach: the Sieve's span is carried into the extra turn"
    );
    // P0's next turn begun with no window since this one, after `opponent` turns of P1's that
    // passed the same way, as a turn passed inside one action leaves them.
    for (opponent, survives) in [(0, true), (1, false)] {
        let mut drive = GameRunner::from_state(runner.state().clone());
        let state = drive.state_mut();
        state.turn_number += 1 + opponent;
        state.players[0].turns_taken += 1;
        state.players[1].turns_taken += opponent;
        act(&mut drive, GameAction::PassPriority);
        assert_eq!(
            carried(drive.state()).len(),
            usize::from(survives),
            "{opponent}"
        );
    }
    pass_until(&mut runner, &|state| {
        state.active_player == P1 && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    assert_eq!(carried(runner.state()), []);
}

/// The offered span and the count the offer suggests.
fn offer_of(state: &GameState) -> (NamedSpan, IterationCount) {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("no offer at {:?}", state.waiting_for);
    };
    let span = play_trace_view(state)
        .and_then(|view| view.offered)
        .expect("the offered span");
    (span, schema.iteration_count.clone())
}

fn fixed(count: &IterationCount) -> u32 {
    match count {
        IterationCount::Fixed(n) => *n,
        other => panic!("a fixed count, not {other:?}"),
    }
}

/// The confirmer's verdicts on the carried spans the trace names at `state`.
fn carried_verdicts(state: &GameState) -> Vec<Result<Vec<String>, OfferRefusal>> {
    confirm_for_tests(state)
        .into_iter()
        .filter(|(span, _)| matches!(span.source, SpanSource::Carried(_)))
        .map(|(_, verdict)| verdict)
        .collect()
}

/// `name` placed on every frame's battlefield under P0 as the same object, there since before
/// the first frame's turn began.
fn place_on_all(frames: &mut [GameState], name: &str, db: &CardDatabase) {
    let before = frames[0].turn_number.saturating_sub(1);
    let (earlier, last) = frames.split_at_mut(frames.len() - 1);
    let last = &mut last[0];
    let id = place(last, P0, name, db);
    for frame in earlier.iter_mut() {
        assert!(
            !frame.objects.contains_key(&id),
            "reach: {name}'s id is free in every earlier frame"
        );
        frame.objects.insert(id, last.objects[&id].clone());
        add_to_zone(frame, id, Zone::Battlefield, P0);
    }
    for frame in frames.iter_mut() {
        let object = frame.objects.get_mut(&id).expect("placed");
        object.entered_battlefield_turn = Some(before);
        object.summoning_sick = false;
    }
}

fn charger_trigger_top(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        && state.phase == Phase::DeclareAttackers
        && state.stack.len() == 1
}

/// CR 733.2a: Attended Healer's "Whenever you gain life for the first time each turn"
/// never sees an event in this combat loop, so it must not cost the loop its offer.
#[test]
fn a_hellkite_charger_period_is_offered_beside_an_idle_attended_healer() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger) = charger_board(
        7,
        true,
        &["Attended Healer"],
        LoopDetectionMode::Interactive,
        db,
    );
    charger_until(
        &mut runner,
        charger,
        |_| true,
        |state| is_offer(state) || combats_begun(state) > 6,
    );
    let (span, _) = offer_of(runner.state());
    assert_eq!(span.reach, PeriodReach::Combat);
    assert_eq!(combats_begun(runner.state()), 2);
}

/// CR 500.8 + CR 733.2a: Hellkite Charger ("Whenever this creature attacks, you may pay
/// {5}{R}{R}. If you do, untap all attacking creatures and after this phase, there is an
/// additional combat phase.") wearing Bear Umbra, whose granted attack trigger untaps the Mountains
/// that pay it, is offered its carried combat span at the next combat's trigger, counted to P1's
/// lethal crossing, and a take ends the game.
#[test]
fn a_hellkite_charger_period_is_offered_at_its_next_combat_and_taken() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let (mut runner, charger) = charger_board(7, true, &[], mode, db);
    charger_until(
        &mut runner,
        charger,
        |_| true,
        |state| is_offer(state) || combats_begun(state) > 6,
    );
    let state = runner.state();
    let (span, count) = offer_of(state);
    assert_eq!(
        (span.source, span.reach, span.cause),
        (
            SpanSource::Carried(0),
            PeriodReach::Combat,
            NamingCause::TriggerTop
        ),
        "{mode:?}"
    );
    assert_eq!(combats_begun(state), 2, "{mode:?}");
    let power = state.objects[&charger]
        .power(Reader::Outside)
        .expect("the Charger's power");
    let life = state.players[1].life;
    let n = fixed(&count);
    assert_eq!(n, ((life + power - 1) / power) as u32, "{mode:?}");

    let before = engine::game::perf_counters::period_batch_counters();
    let events = take(&mut runner, n);
    let batch = engine::game::perf_counters::period_batch_counters().since(before);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) },
        "{mode:?}"
    );
    assert!(
        events.contains(&GameEvent::GameOver { winner: Some(P0) }),
        "{mode:?}"
    );
    assert!(batch.performed >= u64::from(n), "reach: {batch:?} at {n}");
    assert_eq!(
        batch.applied, 0,
        "CR 500.8: a period crossing into a later combat is performed every repetition"
    );
}

/// CR 506.1 + CR 508.1a + CR 613.4c + CR 704.5a + CR 733.2a: beside Moraug, Fury of Akoum ("Each
/// creature you control gets +1/+0 for each time it has attacked this turn."), Hellkite Charger
/// wearing Bear Umbra deals one more damage each combat its period adds, so the period is offered
/// at the first count whose growing damage reaches P1's life, with P0 the predicted winner, and a
/// take of that count ends the game.
#[test]
fn a_hellkite_charger_period_beside_moraug_is_counted_over_its_growing_damage_and_taken() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let (mut runner, charger) = charger_board(7, true, &["Moraug, Fury of Akoum"], mode, db);
    charger_until(
        &mut runner,
        charger,
        |_| true,
        |state| is_offer(state) || combats_begun(state) > 6,
    );
    let state = runner.state();
    let (span, count) = offer_of(state);
    assert_eq!(
        (span.reach, span.cause),
        (PeriodReach::Combat, NamingCause::TriggerTop),
        "{mode:?}"
    );
    // The Charger has attacked in each combat begun: 5 printed, 2 from Bear Umbra, and one
    // per attack from Moraug.
    let first = 7 + combats_begun(state) as i32;
    assert_eq!(
        state.objects[&charger].power(Reader::Outside),
        Some(first),
        "{mode:?}"
    );
    let life = state.players[1].life;
    let n = (1..)
        .find(|&n: &i32| (0..n).map(|k| first + k).sum::<i32>() >= life)
        .expect("the damage reaches P1's life") as u32;
    assert_eq!(fixed(&count), n, "{mode:?}");
    let WaitingFor::LoopShortcut {
        predicted_winner, ..
    } = &state.waiting_for
    else {
        unreachable!("offer_of read the offer");
    };
    assert_eq!(*predicted_winner, Some(P0), "{mode:?}");

    let events = take(&mut runner, n);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) },
        "{mode:?}"
    );
    assert!(
        events.contains(&GameEvent::GameOver { winner: Some(P0) }),
        "{mode:?}"
    );
}

/// The Charger period beside Moraug on `seats` seats, driven to its first offer.
pub(super) fn charger_moraug_offer(seats: u8, db: &CardDatabase) -> (GameRunner, ObjectId) {
    let (mut runner, charger) = charger_board_on(
        seats,
        7,
        true,
        &["Moraug, Fury of Akoum"],
        LoopDetectionMode::Interactive,
        db,
    );
    charger_until(
        &mut runner,
        charger,
        |_| true,
        |state| is_offer(state) || combats_begun(state) > 6,
    );
    (runner, charger)
}

/// CR 508.1b + CR 800.4a + CR 104.2a: on three seats, once P1 leaves, P2 is the one player
/// Hellkite Charger can attack, so its period beside Moraug is counted on past P1's departure. From
/// the second combat, repetition r deals 8 + r (CR 510.1a + CR 613.4c): P1 at 192 leaves at 13
/// and P2 at 200 at 21, ending the game.
#[test]
fn a_hellkite_charger_period_beside_moraug_on_three_seats_attacks_the_last_defender() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger) = charger_moraug_offer(3, db);
    let state = runner.state();
    assert_eq!(combats_begun(state), 2);
    assert_eq!(state.objects[&charger].power(Reader::Outside), Some(9));
    assert_eq!(lives(state), [20, 192, 200]);
    let WaitingFor::LoopShortcut {
        schema,
        predicted_winner,
        ..
    } = &state.waiting_for
    else {
        panic!("no offer at {:?}", state.waiting_for);
    };
    assert_eq!(
        (
            schema.iteration_count.clone(),
            schema.repetition_bound,
            *predicted_winner
        ),
        (
            IterationCount::Fixed(21),
            engine::analysis::decision_template::RepetitionBound::Measured,
            Some(P0)
        )
    );

    // CR 508.1b: one defender is left once P1 leaves, so no defender point is published.
    assert_eq!(
        schema
            .points
            .iter()
            .map(|point| point.slot.point)
            .collect::<Vec<_>>(),
        [engine::analysis::decision_template::ChoicePoint::MayGate]
    );

    let events = take(&mut runner, 21);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -3, -4]);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::GameOver { .. }))
            .count(),
        1
    );
}

/// CR 508.1b + CR 733.2a: on four seats, once P1 leaves, which of P2 and P3 Hellkite Charger
/// attacks is the proposal's choice, so the offer publishes a defender point and declares each
/// next defender. From the second combat repetition k deals 8 + k (CR 510.1a + CR 613.4c): P1 at
/// 192 leaves at 13, P2 at 200 is attacked from the declaration made in repetition 13 and leaves at
/// 21, P3 at 28, ending the game (CR 104.2a).
#[test]
fn a_hellkite_charger_period_beside_moraug_on_four_seats_chooses_the_defenders_its_cards_reach() {
    use engine::analysis::decision_template::{ChoicePoint, DecisionPointKind};
    let db = shared_card_db().expect("card db");
    let (mut runner, charger) = charger_moraug_offer(4, db);
    let state = runner.state();
    assert_eq!(combats_begun(state), 2);
    assert_eq!(lives(state), [20, 192, 200, 200]);
    let (count, winner, schema, declaration) = defender_offer_parts(state);
    assert_eq!((count, winner), (28, Some(P0)));
    let kinds: Vec<(ChoicePoint, Option<Vec<TargetRef>>)> = schema
        .points
        .iter()
        .map(|point| {
            let legal = match &point.kind {
                DecisionPointKind::Targets { legal_targets, .. } => Some(legal_targets.clone()),
                _ => None,
            };
            (point.slot.point, legal)
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (ChoicePoint::MayGate, None),
            (ChoicePoint::AttackTarget, Some(seats(&[P1, P2, P3]))),
        ]
    );
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [(0, player(P1)), (12, player(P2)), (20, player(P3))]
    );

    let events = take(&mut runner, 28);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -3, -4, -31]);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::GameOver { .. }))
            .count(),
        1
    );
}

/// CR 733.2a: the defender allocation P0's interaction previews at the offered count is the
/// declaration a `template: None` declare resolves to, and an empty pin on the defender group
/// takes it.
#[test]
fn a_four_seat_charger_offer_previews_and_completes_the_defenders_it_declares() {
    let db = shared_card_db().expect("card db");
    let (runner, _) = charger_moraug_offer(4, db);
    let offered = runner.state().clone();
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (group, ids) = defender_point(&offered, points);
    assert_eq!(
        previewed_allocation(opportunity, &ids, 28),
        [(player(P1), 12), (player(P2), 8), (player(P3), 8)]
    );

    let taken = submit_defenders(&bound, opportunity, group, 28, &[]).expect("the empty pin");
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(lives(&taken), [20, -3, -4, -31]);
}

/// CR 508.1b + CR 115.1: a defender is chosen, not targeted, so Leyline of Sanctity ("You have
/// hexproof.") under P2 does not keep the declaration from attacking P2, and the offer is the
/// four-seat board's 28.
#[test]
fn a_hexproof_seat_is_still_a_defender_the_charger_period_declares() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, ..) = charger_defender_offer(
        MORAUG_LIVES,
        0,
        true,
        None,
        &[(P2, "Leyline of Sanctity", None)],
        db,
    );
    let (count, winner, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (28, Some(P0)));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger)[1],
        (12, player(P2))
    );
    take(&mut runner, 28);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -3, -4, -31]);
}

/// CR 508.1h: Ghostly Prison ("Creatures can't attack you unless their controller pays {2} for each
/// creature they control that's attacking you.") under P2 makes attacking P2 a cost the record
/// never paid, so the declaration that attacks P3 reaches furthest: P3 leaves at 21 and the next
/// attack, on P2, ends the run there with no winner.
#[test]
fn a_defender_the_record_cannot_attack_ends_the_run_that_declares_it() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, ..) = ghostly_prison_offer(db);
    let (count, winner, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (21, None));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [(0, player(P1)), (12, player(P3))]
    );
    take(&mut runner, 21);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(lives(runner.state()), [20, -3, 200, -4]);
    assert_eq!(eliminated(runner.state()), [P1, P3]);
}

/// CR 508.1b: beside Grizzly Bears, both attackers' declarations name the next defender. Repetition
/// k deals (8 + k) + (3 + k): P1 at 189 leaves at 9, P2 at 15, P3 at 20.
#[test]
fn each_attacker_of_a_charger_period_is_declared_its_next_defender() {
    use engine::analysis::decision_template::ChoicePoint;
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, bears, _) =
        charger_defender_offer(MORAUG_LIVES, 0, true, Some("Grizzly Bears"), &[], db);
    let bears = bears.expect("the Bears");
    let state = runner.state();
    assert_eq!(lives(state), [20, 189, 200, 200]);
    let (count, winner, schema, declaration) = defender_offer_parts(state);
    assert_eq!((count, winner), (20, Some(P0)));
    assert_eq!(
        schema
            .points
            .iter()
            .filter(|point| point.slot.point == ChoicePoint::AttackTarget)
            .count(),
        2
    );
    let declaration = declaration.expect("a declaration");
    for attacker in [charger, bears] {
        assert_eq!(
            defender_pin(declaration, attacker),
            [(0, player(P1)), (8, player(P2)), (14, player(P3))]
        );
    }
    take(&mut runner, 20);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, 0, -16, -35]);
}

/// CR 733.2a: P0 submits its own defender allocation, P3 before P2, which no offer record holds;
/// the declaration is performed as submitted and its take is bounded by its own performance.
#[test]
fn a_submitted_defender_allocation_is_taken_as_declared() {
    let db = shared_card_db().expect("card db");
    let (runner, _) = charger_moraug_offer(4, db);
    let offered = runner.state().clone();
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (group, ids) = defender_point(&offered, points);
    let allocation = [
        (ids[0].clone(), 12),
        (ids[2].clone(), 8),
        (ids[1].clone(), 8),
    ];
    let taken =
        submit_defenders(&bound, opportunity, group, 28, &allocation).expect("the allocation");
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(lives(&taken), [20, -3, -31, -4]);
}

/// CR 508.1h + CR 733.2a: on the Ghostly Prison board a declaration attacking P2 after P1 stops at
/// P2's tax, a cost the declaration does not contain, so it reaches below the 21 it states: the
/// ingress refuses it, and a declare of it through the reducer is handed back.
#[test]
fn a_defender_declaration_whose_performance_stops_early_is_refused() {
    use engine::analysis::decision_template::{
        AnnouncementSubject, Ranking, TargetPin, TargetSchedule,
    };
    use engine::types::interaction::InteractionReasonCode;
    let db = shared_card_db().expect("card db");
    let (runner, charger, ..) = ghostly_prison_offer(db);
    let offered = runner.state().clone();
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (group, ids) = defender_point(&offered, points);
    let allocation = [(ids[0].clone(), 12), (ids[1].clone(), 9)];
    assert_eq!(
        submit_defenders(&bound, opportunity, group, 21, &allocation).map(|_| ()),
        Err(InteractionReasonCode::ConstraintUnsatisfied)
    );

    let (_, _, _, declaration) = defender_offer_parts(&offered);
    let mut template = declaration.expect("a declaration").clone();
    let schedule = TargetPin::Scheduled(TargetSchedule::Piecewise(vec![
        (0, Ranking::one(AnnouncementSubject::Seat(P1))),
        (12, Ranking::one(AnnouncementSubject::Seat(P2))),
    ]));
    let replaced = template
        .decisions
        .iter_mut()
        .filter_map(|decision| match decision {
            PinnedDecision::Targets { slot, targets } if attacker_slot(slot) == Some(charger) => {
                Some(targets)
            }
            _ => None,
        })
        .map(|targets| *targets = vec![schedule.clone()])
        .count();
    assert_eq!(
        replaced, 1,
        "reach: the declaration pins the Charger's defender"
    );
    let mut runner = GameRunner::from_state(offered);
    let events = act_events(
        &mut runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(21),
            template: Some(template),
        },
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::GameOver { .. })));
}

/// CR 508.1b + CR 120.3c + CR 704.5i: with Ajani Goldmane (loyalty 4) under P2 the defender point
/// lists the planeswalker beside the seats, and a submitted declaration attacking it once kills it
/// in repetition 14, after which P2 leaves at 22 and P3 at 28.
#[test]
fn a_planeswalker_is_a_defender_the_charger_period_may_declare() {
    let db = shared_card_db().expect("card db");
    let (runner, _, _, placed) = ajani_offer(None, db);
    let ajani = placed[0];
    let offered = runner.state().clone();
    let (count, _, _, _) = defender_offer_parts(&offered);
    assert_eq!(count, 28);
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (group, ids) = defender_point(&offered, points);
    assert_eq!(
        candidate_targets(&offered),
        [player(P1), player(P2), player(P3), TargetRef::Object(ajani)]
    );
    assert_eq!(
        previewed_allocation(opportunity, &ids, 28),
        [(player(P1), 12), (player(P2), 8), (player(P3), 8)]
    );
    let allocation = [
        (ids[0].clone(), 12),
        (ids[3].clone(), 1),
        (ids[1].clone(), 8),
        (ids[2].clone(), 7),
    ];
    let taken =
        submit_defenders(&bound, opportunity, group, 28, &allocation).expect("the allocation");
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(lives(&taken), [20, -3, -12, -1]);
    assert!(!taken.battlefield.contains(&ajani));
}

/// CR 800.4a: Ajani Goldmane under P2 with loyalty 204 leaves with P2, so the defender runs are
/// ranked by where each completed run ends. At the stop at index 12, P2 reaches 28, P3 and Ajani
/// 34 (P3 kept, first of the tie); at index 20, Ajani reaches 34 and P2 28.
#[test]
fn the_charger_period_keeps_the_defender_whose_completed_run_reaches_furthest() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, _, placed) = ajani_offer(Some(204), db);
    let ajani = placed[0];
    let (count, winner, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (34, Some(P0)));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [
            (0, player(P1)),
            (12, player(P3)),
            (20, TargetRef::Object(ajani)),
            (27, player(P2))
        ]
    );
    take(&mut runner, 34);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -3, -37, -4]);
    assert!(!runner.state().battlefield.contains(&ajani));
}

/// CR 508.1b + CR 120.3c + CR 704.5i: Ajani Goldmane under P2 with loyalty 300 absorbs repetitions
/// 14–25, so the run attacking it is kept; P2 then leaves at 31 and P3 at 36.
#[test]
fn a_planeswalker_defenders_run_is_the_one_the_charger_period_keeps() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, _, placed) = ajani_offer(Some(300), db);
    let ajani = placed[0];
    let offered = runner.state().clone();
    let (count, winner, _, declaration) = defender_offer_parts(&offered);
    assert_eq!((count, winner), (36, Some(P0)));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [
            (0, player(P1)),
            (12, TargetRef::Object(ajani)),
            (24, player(P2)),
            (30, player(P3))
        ]
    );
    let (_, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (_, ids) = defender_point(&offered, points);
    assert_eq!(
        previewed_allocation(opportunity, &ids, 36),
        [
            (player(P1), 12),
            (TargetRef::Object(ajani), 12),
            (player(P2), 6),
            (player(P3), 6)
        ]
    );
    take(&mut runner, 36);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -3, -19, -10]);
    assert!(!runner.state().battlefield.contains(&ajani));
}

/// CR 120.3a + CR 733.2a: paid with one Ancient Tomb ("{T}: Add {C}{C}. This land deals 2 damage to
/// you."), the Charger period costs P0 life each combat, so it is counted by performance, and the
/// counted offer declares each next defender: P1 leaves at 2, P2 at 5, P3 at 8, P0 at 2 winning.
#[test]
fn a_counted_charger_period_declares_the_defenders_its_count_reaches() {
    use engine::analysis::decision_template::{ChoicePoint, DecisionPointKind};
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, ..) = charger_defender_offer([20; 4], 1, false, None, &[], db);
    let state = runner.state();
    assert_eq!(lives(state), [18, 13, 20, 20]);
    let (count, winner, schema, declaration) = defender_offer_parts(state);
    assert_eq!((count, winner), (8, Some(P0)));
    assert_eq!(
        schema
            .points
            .iter()
            .map(|point| point.slot.point)
            .collect::<Vec<_>>(),
        [ChoicePoint::MayGate, ChoicePoint::AttackTarget]
    );
    assert!(matches!(
        &schema.points[1].kind,
        DecisionPointKind::Targets { legal_targets, .. } if *legal_targets == seats(&[P1, P2, P3])
    ));
    let declaration = declaration.expect("a declaration");
    assert_eq!(
        defender_pin(declaration, charger),
        [(0, player(P1)), (1, player(P2)), (4, player(P3))]
    );
    let WaitingFor::LoopShortcut { period, .. } = &state.waiting_for else {
        unreachable!("an offer stands");
    };
    let records = serde_json::to_value(period).expect("serializes")["performed"].clone();
    assert_eq!(records.as_array().map(Vec::len), Some(1), "{records}");
    assert_eq!(
        (&records[0]["decisions"], &records[0]["reach"]),
        (
            &serde_json::to_value(&declaration.decisions).expect("serializes"),
            &serde_json::json!(8)
        )
    );
    take(&mut runner, 8);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [2, -1, -1, -1]);
}

/// CR 704.5a + CR 733.2a: with two Ancient Tombs the payment takes P0 to 0 in repetition 4, so the
/// counted offer is 3, attacking P2 once P1 leaves.
#[test]
fn a_counted_charger_period_is_bounded_by_its_proposers_survival() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, ..) = charger_defender_offer([20; 4], 2, false, None, &[], db);
    assert_eq!(lives(runner.state()), [16, 13, 20, 20]);
    let (count, _, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!(count, 3);
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [(0, player(P1)), (1, player(P2))]
    );
    take(&mut runner, 3);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(lives(runner.state()), [4, -1, 13, 20]);
    assert!(!eliminated(runner.state()).contains(&P0));
}

/// CR 733.2a: on the Ancient Tomb board P0 submits P3 before P2, which the counted offer did not
/// publish; it is judged by its own performance and taken, P3 leaving before P2.
#[test]
fn a_counted_charger_offer_takes_a_submitted_defender_allocation() {
    let db = shared_card_db().expect("card db");
    let (runner, ..) = charger_defender_offer([20; 4], 1, false, None, &[], db);
    let offered = runner.state().clone();
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (group, ids) = defender_point(&offered, points);
    let allocation = [
        (ids[0].clone(), 1),
        (ids[2].clone(), 3),
        (ids[1].clone(), 4),
    ];
    let mut declared = bound.clone();
    let applied = submit_interaction(
        &mut declared,
        P0,
        defender_submission(opportunity, group, 8, &allocation),
    )
    .map_err(|error| error.code)
    .expect("the allocation");
    let mut runner = GameRunner::from_state(declared);
    let mut events = applied.result.events;
    events.extend(accept(&mut runner));
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [2, -1, -1, -1]);
    assert_eq!(eliminations(&events), [P1, P3, P2]);
}

/// CR 800.4a: Underworld Dreams ("Whenever an opponent draws a card, this enchantment deals 1
/// damage to that player.") under P3 charges P0 for Beast, Erudite Aerialist's draw ("Whenever
/// Beast deals combat damage to a player, draw a card.") only while P3 is in the game, so the
/// counting replay keeps the defender order that removes P3 first: P0 then survives to win at 6,
/// where attacking P2 first leaves P0 out in repetition 6.
#[test]
fn a_counted_charger_period_keeps_the_defender_order_its_proposer_survives_longest() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, beast, _) = charger_defender_offer(
        [19, 30, 20, 20],
        1,
        false,
        Some("Beast, Erudite Aerialist"),
        &[(P3, "Underworld Dreams", None)],
        db,
    );
    let beast = beast.expect("Beast");
    assert_eq!(lives(runner.state()), [16, 20, 20, 20]);
    let (count, winner, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (6, Some(P0)));
    let declaration = declaration.expect("a declaration");
    for attacker in [charger, beast] {
        assert_eq!(
            defender_pin(declaration, attacker),
            [(0, player(P1)), (1, player(P3)), (3, player(P2))]
        );
    }
    take(&mut runner, 6);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [1, 0, 0, 0]);
}

/// CR 733.2a: a charged defender run resumed at its stop holds the library record its run from
/// the frame holds.
#[test]
fn a_charged_defender_run_resumed_at_its_stop_keeps_its_library_record() {
    let db = shared_card_db().expect("card db");
    let checks = engine::game::period_confirm::ResumedRunsChecked::enter();
    let (runner, ..) = charger_defender_offer(
        [19, 30, 20, 20],
        1,
        false,
        Some("Beast, Erudite Aerialist"),
        &[(P3, "Underworld Dreams", None)],
        db,
    );
    assert!(
        checks.checked() > 0,
        "a charged candidate run resumes at a stop"
    );
    assert!(
        checks.recorded() > 0,
        "a resumed candidate run holds a library record"
    );
    let (count, winner, ..) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (6, Some(P0)));
}

/// CR 120.3a + CR 704.5a + CR 733.2a: the Charger period published from its defender walk is
/// declared at the most repetitions its proposer survives, which leave it cards to draw.
#[test]
fn a_counted_charger_period_published_by_its_defender_declares_from_its_kept_run() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, ..) = charger_defender_offer(
        [19, 30, 20, 20],
        2,
        false,
        Some("Beast, Erudite Aerialist"),
        &[],
        db,
    );
    let state = runner.state();
    assert_eq!(lives(state), [15, 20, 20, 20]);
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        panic!("an offer, got {:?}", state.waiting_for);
    };
    let signature = certificate.per_cycle.as_ref().expect("a stated repetition");
    assert_eq!(signature.scope, SignatureScope::OneRepetition);
    assert_eq!(signature.period.delta.library_delta.get(&P0), Some(&-1));
    assert_eq!(state.library_of(P0).len(), 24);
    let (count, winner, _, declaration) = defender_offer_parts(state);
    assert_eq!((count, winner), (3, None));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [(0, player(P1)), (1, player(P2))]
    );
    let declare = ai_declare(state);
    assert!(matches!(
        declare,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            ..
        }
    ));
    take_declared(&mut runner, declare);
    assert_eq!(lives(runner.state()), [3, 0, 10, 20]);
    assert_eq!(runner.state().library_of(P0).len(), 21);

    let (dreams, ..) = charger_defender_offer(
        [19, 30, 20, 20],
        2,
        false,
        Some("Beast, Erudite Aerialist"),
        &[(P3, "Underworld Dreams", None)],
        db,
    );
    assert_eq!(defender_offer_parts(dreams.state()).0, 2);
    assert!(matches!(
        ai_declare(dreams.state()),
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(2),
            ..
        }
    ));
}

/// CR 800.4a + CR 704.5i: five defenders at the first stop make a tree larger than the walk's
/// budget. On the first board the depth-first walk spends its runs before the best order, which
/// begins with Archangel Elspeth, and keeps the first of the 13-repetition wins; on the second it
/// stops with Garruk Wildspeaker's run cut short at index 10, and the greedy finish attacks P2 to
/// win at 12.
#[test]
fn a_defender_walk_past_its_budget_keeps_and_finishes_its_furthest_run() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, _, placed) = charger_defender_offer(
        [20, 32, 40, 40],
        0,
        true,
        None,
        &[
            (P2, "Ajani Goldmane", None),
            (P3, "Ajani, Caller of the Pride", None),
            (P3, "Archangel Elspeth", Some(40)),
        ],
        db,
    );
    let (count, winner, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (13, Some(P0)));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [
            (0, player(P1)),
            (2, player(P2)),
            (6, TargetRef::Object(placed[1])),
            (7, TargetRef::Object(placed[2])),
            (10, player(P3))
        ]
    );
    take(&mut runner, 13);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -6, -14, -1]);

    let (mut runner, charger, _, placed) = charger_defender_offer(
        [20, 32, 20, 20],
        0,
        true,
        None,
        &[
            (P2, "Ajani Goldmane", None),
            (P2, "Garruk Wildspeaker", Some(80)),
            (P3, "Ajani, Caller of the Pride", None),
            (P3, "Archangel Elspeth", None),
        ],
        db,
    );
    let (count, winner, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (12, Some(P0)));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [
            (0, player(P1)),
            (2, player(P3)),
            (4, TargetRef::Object(placed[0])),
            (5, TargetRef::Object(placed[1])),
            (10, player(P2))
        ]
    );
    take(&mut runner, 12);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -6, 0, -5]);
}

/// CR 800.4a + CR 704.5i: the walk completes each candidate's run before running the next, so its
/// fifteen runs reach the order beginning with its third candidate, Ajani Goldmane under P3, which
/// wins at 13.
#[test]
fn a_defender_walk_completes_each_candidates_run_before_the_next() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, _, placed) = charger_defender_offer(
        [20, 32, 40, 60],
        0,
        true,
        None,
        &[
            (P3, "Ajani Goldmane", None),
            (P2, "Ajani, Caller of the Pride", None),
        ],
        db,
    );
    let (count, winner, _, declaration) = defender_offer_parts(runner.state());
    assert_eq!((count, winner), (13, Some(P0)));
    assert_eq!(
        defender_pin(declaration.expect("a declaration"), charger),
        [
            (0, player(P1)),
            (2, TargetRef::Object(placed[0])),
            (3, player(P3)),
            (8, TargetRef::Object(placed[1])),
            (9, player(P2))
        ]
    );
    take(&mut runner, 13);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), [20, -6, -20, -15]);
}

/// The four-seat Moraug board's starting lives.
const MORAUG_LIVES: [i32; 4] = [20, 200, 200, 200];

/// A permanent a defender board places: its controller, its printed name, and the loyalty the test
/// places on it in place of its printed loyalty.
type Placed<'a> = (PlayerId, &'a str, Option<u32>);

/// Hellkite Charger wearing Bear Umbra on four seats at `lives`, paid by seven mana from lands of
/// which `tombs` are Ancient Tombs and the rest Mountains, beside Moraug, Fury of Akoum when
/// `moraug`, with `beside` attacking P1 beside it every combat and `placed` on the battlefield,
/// driven to its first offer; the runner, the Charger, `beside`, and `placed` in order.
fn charger_defender_offer(
    lives: [i32; 4],
    tombs: usize,
    moraug: bool,
    beside: Option<&str>,
    placed: &[Placed<'_>],
    db: &CardDatabase,
) -> (GameRunner, ObjectId, Option<ObjectId>, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for (seat, life) in (0..4).map(PlayerId).zip(lives) {
        scenario.with_life(seat, life);
        scenario.with_library_top(seat, &["Island"; 25]);
    }
    let charger = scenario.add_real_card(P0, "Hellkite Charger", Zone::Battlefield, db);
    for _ in 0..7 - 2 * tombs {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    for _ in 0..tombs {
        scenario.add_real_card(P0, "Ancient Tomb", Zone::Battlefield, db);
    }
    if moraug {
        scenario.add_real_card(P0, "Moraug, Fury of Akoum", Zone::Battlefield, db);
    }
    let beside = beside.map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db));
    let placed_ids: Vec<ObjectId> = placed
        .iter()
        .map(|(seat, name, _)| scenario.add_real_card(*seat, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for (id, (.., loyalty)) in placed_ids.iter().zip(placed) {
        if let Some(loyalty) = loyalty {
            let object = runner.state_mut().objects.get_mut(id).expect("placed");
            object
                .counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, *loyalty);
        }
    }
    let aura = place(runner.state_mut(), P0, "Bear Umbra", db);
    attach_to(runner.state_mut(), aura, charger);
    for _ in 0..4000 {
        let state = runner.state();
        if is_offer(state) || combats_begun(state) > 8 || state.game_end.is_some() {
            break;
        }
        let action = match (&state.waiting_for, beside) {
            (WaitingFor::DeclareAttackers { player, .. }, Some(beside)) if *player == P0 => {
                GameAction::DeclareAttackers {
                    attacks: vec![
                        (charger, AttackTarget::Player(P1)),
                        (beside, AttackTarget::Player(P1)),
                    ],
                    bands: vec![],
                }
            }
            (WaitingFor::TriggerTargetSelection { .. }, Some(_)) => GameAction::ChooseTarget {
                target: Some(player(P1)),
            },
            _ => charger_action(state, charger, true),
        };
        act(&mut runner, action);
    }
    assert!(
        is_offer(runner.state()),
        "reach: the Charger period is offered"
    );
    (runner, charger, beside, placed_ids)
}

/// Each of `seatings`' offer frame lives, offered count and predicted winner, and the prompt its
/// take ends at, on the four-seat Charger board beside Thorncaster Sliver.
fn sliver_ping_offers(
    seatings: &[[i32; 4]],
    db: &CardDatabase,
) -> Vec<(Vec<i32>, u32, Option<PlayerId>, WaitingFor)> {
    seatings
        .iter()
        .map(|&seating| {
            let (mut runner, ..) =
                charger_defender_offer(seating, 0, false, Some("Thorncaster Sliver"), &[], db);
            let frame = lives(runner.state());
            let (count, winner, ..) = defender_offer_parts(runner.state());
            assert_eq!(stated_until(runner.state()), Some(2), "{seating:?}");
            take(&mut runner, count);
            (frame, count, winner, runner.state().waiting_for.clone())
        })
        .collect()
}

/// CR 508.1b + CR 603.3d + CR 601.2c + CR 733.2a: Hellkite Charger wearing Bear Umbra attacks
/// beside Thorncaster Sliver ("Sliver creatures you control have "Whenever this creature attacks,
/// it deals 1 damage to any target.""), its ping aimed at P1 to the offer. Each repetition deals 9
/// combat damage to a defender, then 1 from the next ping, and each death overkills by at most 8,
/// so N repetitions satisfy 10N − 1 ≤ 19 + P2 + P3 + 24: 8 here, whichever of P2 and P3 is at 25,
/// because the ping's seat is the proposal's once the seat it names has left.
#[test]
fn a_charger_period_beside_a_seat_aimed_attack_trigger_offers_its_count_for_either_seating() {
    let db = shared_card_db().expect("card db");
    let over = WaitingFor::GameOver { winner: Some(P0) };
    assert_eq!(
        sliver_ping_offers(&[[20, 30, 20, 25], [20, 30, 25, 20]], db),
        [
            (vec![20, 19, 20, 25], 8, Some(P0), over.clone()),
            (vec![20, 19, 25, 20], 8, Some(P0), over),
        ]
    );
}

/// CR 508.1b + CR 603.3d + CR 733.2a: the same board with P2 or P3 at 45: 10N − 1 ≤ 19 + 65 + 24,
/// so 10.
#[test]
fn a_charger_period_beside_a_seat_aimed_attack_trigger_offers_ten_for_either_seating_of_45() {
    let db = shared_card_db().expect("card db");
    let over = WaitingFor::GameOver { winner: Some(P0) };
    assert_eq!(
        sliver_ping_offers(&[[20, 30, 20, 45], [20, 30, 45, 20]], db),
        [
            (vec![20, 19, 20, 45], 10, Some(P0), over.clone()),
            (vec![20, 19, 45, 20], 10, Some(P0), over),
        ]
    );
}

/// CR 508.1b + CR 603.3d + CR 601.2c + CR 733.2a: Hellkite Charger wearing Bear Umbra attacks
/// beside Thorncaster Sliver ("Sliver creatures you control have "Whenever this creature attacks,
/// it deals 1 damage to any target.""). A declaration that keeps the published defenders and
/// re-aims the ping pins a defender, so its own performance bounds its take: P1 then P2 each take
/// 9 combat damage a repetition plus the ping, and the ping declared as P2 leaves names P2.
#[test]
fn a_declaration_that_pins_defenders_and_re_aims_a_target_is_taken_on_its_own_receipt() {
    use engine::analysis::decision_template::{
        AnnouncementSubject, ChoicePoint, Ranking, TargetPin, TargetSchedule,
    };
    let db = shared_card_db().expect("card db");
    let (runner, ..) = charger_defender_offer(
        [20, 30, 20, 25],
        0,
        false,
        Some("Thorncaster Sliver"),
        &[],
        db,
    );
    let offered = runner.state().clone();
    let ping = |seats: [PlayerId; 3]| {
        vec![TargetPin::Scheduled(TargetSchedule::Piecewise(
            [0, 1, 6]
                .into_iter()
                .zip(seats)
                .map(|(start, seat)| (start, Ranking::one(AnnouncementSubject::Seat(seat))))
                .collect(),
        ))]
    };
    let (_, _, _, declaration) = defender_offer_parts(&offered);
    let mut template = declaration.expect("a declaration").clone();
    let published = ping([P1, P3, P2]);
    let re_aimed = template
        .decisions
        .iter_mut()
        .filter_map(|decision| match decision {
            PinnedDecision::Targets { slot, targets }
                if slot.point == ChoicePoint::AnnouncedTarget && *targets == published =>
            {
                Some(targets)
            }
            _ => None,
        })
        .map(|targets| *targets = ping([P1, P2, P3]))
        .count();
    assert_eq!(
        re_aimed, 1,
        "reach: the declaration pins the published ping"
    );
    let declare = |count: u32| {
        let mut runner = GameRunner::from_state(offered.clone());
        act(
            &mut runner,
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(count),
                template: Some(template.clone()),
            },
        );
        accept(&mut runner);
        (runner.state().waiting_for.clone(), lives(runner.state()))
    };
    let priority = WaitingFor::Priority { player: P0 };
    assert_eq!(declare(5), (priority.clone(), lives(&offered)));
    assert_eq!(declare(4), (priority, vec![20, 0, 0, 25]));
}

/// The four-seat Moraug board with Ghostly Prison under P2, at its offer.
fn ghostly_prison_offer(
    db: &CardDatabase,
) -> (GameRunner, ObjectId, Option<ObjectId>, Vec<ObjectId>) {
    charger_defender_offer(
        MORAUG_LIVES,
        0,
        true,
        None,
        &[(P2, "Ghostly Prison", None)],
        db,
    )
}

/// The four-seat Moraug board with Ajani Goldmane under P2 at `loyalty` (its printed 4 when `None`),
/// at its offer.
fn ajani_offer(
    loyalty: Option<u32>,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, Option<ObjectId>, Vec<ObjectId>) {
    charger_defender_offer(
        MORAUG_LIVES,
        0,
        true,
        None,
        &[(P2, "Ajani Goldmane", loyalty)],
        db,
    )
}

/// The standing offer's count, predicted winner, schema and published declaration.
fn defender_offer_parts(
    state: &GameState,
) -> (
    u32,
    Option<PlayerId>,
    &engine::analysis::decision_template::ShortcutDecisionSchema,
    Option<&engine::analysis::decision_template::DecisionTemplate>,
) {
    let WaitingFor::LoopShortcut {
        schema,
        predicted_winner,
        declaration,
        ..
    } = &state.waiting_for
    else {
        panic!("no offer at {:?}", state.waiting_for);
    };
    (
        fixed(&schema.iteration_count),
        *predicted_winner,
        schema,
        declaration.as_ref(),
    )
}

fn player(seat: PlayerId) -> TargetRef {
    TargetRef::Player(seat)
}

fn seats(seats: &[PlayerId]) -> Vec<TargetRef> {
    seats.iter().copied().map(player).collect()
}

/// The attacker an `AttackTarget` slot names.
fn attacker_slot(slot: &engine::analysis::decision_template::DecisionSlot) -> Option<ObjectId> {
    use engine::types::game_state::YieldTarget;
    match (&slot.point, &slot.source) {
        (
            engine::analysis::decision_template::ChoicePoint::AttackTarget,
            YieldTarget::ThisObject { source_id, .. },
        ) => Some(*source_id),
        _ => None,
    }
}

/// The defender schedule `template` pins at `attacker`'s `AttackTarget` slot: each segment's start
/// and the defender it names.
fn defender_pin(
    template: &engine::analysis::decision_template::DecisionTemplate,
    attacker: ObjectId,
) -> Vec<(u32, TargetRef)> {
    use engine::analysis::decision_template::{AnnouncementSubject, TargetPin, TargetSchedule};
    use engine::types::game_state::YieldTarget;
    let targets = template
        .decisions
        .iter()
        .find_map(|decision| match decision {
            PinnedDecision::Targets { slot, targets } if attacker_slot(slot) == Some(attacker) => {
                Some(targets)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no defender pin for {attacker:?} in {template:?}"));
    let [TargetPin::Scheduled(TargetSchedule::Piecewise(segments))] = targets.as_slice() else {
        panic!("a piecewise defender pin, got {targets:?}");
    };
    segments
        .iter()
        .map(|(start, ranking)| {
            let defender = match ranking.head() {
                AnnouncementSubject::Seat(seat) => player(*seat),
                AnnouncementSubject::Object(YieldTarget::ThisObject { source_id, .. }) => {
                    TargetRef::Object(*source_id)
                }
                other => panic!("a live defender, got {other:?}"),
            };
            (*start, defender)
        })
        .collect()
}

/// The legal set of the standing offer's first defender point.
fn candidate_targets(state: &GameState) -> Vec<TargetRef> {
    use engine::analysis::decision_template::DecisionPointKind;
    let (_, _, schema, _) = defender_offer_parts(state);
    schema
        .points
        .iter()
        .find_map(|point| match &point.kind {
            DecisionPointKind::Targets { legal_targets, .. }
                if attacker_slot(&point.slot).is_some() =>
            {
                Some(legal_targets.clone())
            }
            _ => None,
        })
        .expect("a defender point")
}

/// The group of the interaction's defender point, and its candidate ids, each paired with the
/// defender of the same place in the offer's legal set.
fn defender_point(
    state: &GameState,
    points: &[InteractionShortcutPoint],
) -> (
    u32,
    Vec<(engine::types::interaction::InteractionChoiceId, TargetRef)>,
) {
    let point = points
        .iter()
        .find(|point| point.kind == InteractionShortcutPointKind::Defender)
        .expect("a defender point");
    let ids = point
        .candidate_ids
        .iter()
        .cloned()
        .zip(candidate_targets(state))
        .collect();
    (point.group, ids)
}

/// The allocation `opportunity` previews at `count`, by the defender each id names.
fn previewed_allocation(
    opportunity: &InteractionOpportunity,
    ids: &[(engine::types::interaction::InteractionChoiceId, TargetRef)],
    count: u32,
) -> Vec<(TargetRef, u32)> {
    let InteractionOpportunityResponse::Schema {
        spec: InteractionResponseSpec::Shortcut { preview, .. },
        ..
    } = &opportunity.response
    else {
        panic!("a shortcut schema");
    };
    let element = preview
        .iter()
        .find(|element| element.count == count)
        .unwrap_or_else(|| panic!("a preview at {count}"));
    element
        .allocation
        .iter()
        .map(|part| {
            let (_, defender) = ids
                .iter()
                .find(|(id, _)| *id == part.choice_id)
                .expect("a published id");
            (defender.clone(), part.amount)
        })
        .collect()
}

/// P0's interaction response declaring `count` with `allocation` on the defender `group`, by
/// candidate id and amount; an empty allocation is the empty pin.
fn defender_submission(
    opportunity: &InteractionOpportunity,
    group: u32,
    count: u32,
    allocation: &[(
        (engine::types::interaction::InteractionChoiceId, TargetRef),
        u32,
    )],
) -> InteractionSubmission {
    use engine::types::interaction::AmountAssignment;
    let amounts: Vec<AmountAssignment> = allocation
        .iter()
        .map(|((choice_id, _), amount)| AmountAssignment {
            choice_id: choice_id.clone(),
            amount: *amount,
        })
        .collect();
    InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Shortcut {
            decision: InteractionShortcutDecision::Fixed { iterations: count },
            pins: vec![InteractionShortcutPin {
                group,
                choice_ids: amounts.iter().map(|part| part.choice_id.clone()).collect(),
                amounts,
            }],
        },
    }
}

/// [`defender_submission`] submitted to `bound` and accepted by every seat asked: the state it
/// leaves, or the submission's refusal, with `bound` unchanged.
fn submit_defenders(
    bound: &GameState,
    opportunity: &InteractionOpportunity,
    group: u32,
    count: u32,
    allocation: &[(
        (engine::types::interaction::InteractionChoiceId, TargetRef),
        u32,
    )],
) -> Result<GameState, engine::types::interaction::InteractionReasonCode> {
    let mut declared = bound.clone();
    let submitted = submit_interaction(
        &mut declared,
        P0,
        defender_submission(opportunity, group, count, allocation),
    );
    if let Err(error) = submitted {
        assert_eq!(declared.waiting_for, bound.waiting_for, "the offer stands");
        assert_eq!(lives(&declared), lives(bound), "nothing is performed");
        return Err(error.code);
    }
    let mut runner = GameRunner::from_state(declared);
    accept(&mut runner);
    Ok(runner.state().clone())
}

/// CR 508.1a + CR 510.1a + CR 613.4c: Moraug, Fury of Akoum's "+1/+0 for each time it has
/// attacked this turn" counts the attack being declared (Scryfall ruling: "The first time a
/// creature attacks in a turn, the +1/+0 bonus will apply to the combat damage it deals during
/// that combat."), so Hellkite Charger wearing Bear Umbra deals 8, 9 and 10 in its first three
/// combats.
#[test]
fn moraug_counts_the_attack_being_declared_in_the_damage_it_deals() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger) = charger_board(
        7,
        true,
        &["Moraug, Fury of Akoum"],
        LoopDetectionMode::Off,
        db,
    );
    let mut lives = vec![runner.state().players[1].life];
    for combat in 2..=4 {
        charger_until(
            &mut runner,
            charger,
            |_| true,
            |state| combats_begun(state) == combat && charger_trigger_top(state),
        );
        lives.push(runner.state().players[1].life);
    }
    assert_eq!(lives, [200, 192, 183, 173]);
}

/// Row 1's trigger-top frames at its second and third combats, with `other` on both battlefields.
fn charger_frames(other: &str, db: &CardDatabase) -> [GameState; 2] {
    let (mut runner, charger) = charger_board(7, true, &[], LoopDetectionMode::Off, db);
    let mut frame = |combat: u32| {
        charger_until(
            &mut runner,
            charger,
            |_| true,
            |state| combats_begun(state) == combat && charger_trigger_top(state),
        );
        runner.state().clone()
    };
    let mut frames = [frame(2), frame(3)];
    place_on_all(&mut frames, other, db);
    frames
}

/// CR 733.2a: the Charger's second combat grows the attack history Moraug's static reads, so the
/// history cover refuses that pair beside Moraug and admits it beside Grizzly Bears.
#[test]
fn the_history_cover_refuses_a_grown_attack_history_a_live_static_reads() {
    let db = shared_card_db().expect("card db");
    let [prior, current] = charger_frames("Grizzly Bears", db);
    assert!(
        !loop_states_equal_modulo_resources(&prior, &current),
        "reach: the comparand refuses the grown history"
    );
    assert!(history_covers_for_tests(&prior, &current));
    for reader in ["Moraug, Fury of Akoum", "Aurelia, the Warleader"] {
        let [prior, current] = charger_frames(reader, db);
        assert!(!history_covers_for_tests(&prior, &current), "{reader}");
    }
}

/// CR 601.3 + CR 702.170d + CR 733.2a: the history cover reads a casting-permission grant by its
/// permission. Ramirez DePietro, Pillager's "You may cast that card for as long as it remains
/// exiled." reads no history, so the Charger's frames and the Time Warp board's turn frames are
/// admitted beside it. Kellan Joins Up's "it becomes plotted" (CR 702.170c) reads the turn, which
/// the Charger's frames share and the turn frames grow.
#[test]
fn the_history_cover_reads_a_casting_permission_grant_by_its_permission() {
    let db = shared_card_db().expect("card db");
    for (other, turn_cover) in [
        (
            "Ramirez DePietro, Pillager",
            Some(RecurrenceCover::TurnCycle),
        ),
        ("Kellan Joins Up", None),
    ] {
        let [prior, current] = charger_frames(other, db);
        assert!(
            !loop_states_equal_modulo_resources(&prior, &current),
            "reach: the comparand refuses the grown history beside {other}"
        );
        assert!(history_covers_for_tests(&prior, &current), "{other}");
        assert_eq!(
            warp_verdict(&warp_frames(&[other], db)),
            ObjectGrowthVerdict::ResourceRecurrence(turn_cover),
            "{other}"
        );
    }
}

const MYR: [&str; 5] = [
    "Gold Myr",
    "Silver Myr",
    "Leaden Myr",
    "Iron Myr",
    "Copper Myr",
];

/// P0's precombat main with Najeela, the Blade-Blossom, Sinister Monolith, the five Myr that tap
/// for Najeela's five colors and, when `urtet`, Urtet, Remnant of Memnarch; P1 at 20 life.
fn najeela_board(urtet: bool, mode: LoopDetectionMode, db: &CardDatabase) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 20);
    scenario.with_library_top(P0, &["Island"; 10]);
    scenario.with_library_top(P1, &["Island"; 10]);
    scenario.add_real_card(P0, "Najeela, the Blade-Blossom", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Sinister Monolith", Zone::Battlefield, db);
    if urtet {
        scenario.add_real_card(P0, "Urtet, Remnant of Memnarch", Zone::Battlefield, db);
    }
    let myr: Vec<ObjectId> = MYR
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    // CR 302.6: the Myr have been under P0's control since P0's turn began.
    let turn = runner.state().turn_number;
    for id in myr {
        let object = runner.state_mut().objects.get_mut(&id).expect("a Myr");
        object.summoning_sick = false;
        object.entered_battlefield_turn = Some(turn.saturating_sub(1));
    }
    runner
}

/// Najeela's period at each beginning of combat: tap the five Myr, then activate Najeela's
/// "{W}{U}{B}{R}{G}: Untap all attacking creatures. ... After this phase, there is an additional
/// combat phase."; no attack, and every other priority passed.
fn najeela_step(runner: &mut GameRunner) {
    let state = runner.state();
    let action = match &state.waiting_for {
        WaitingFor::Priority { player }
            if *player == P0 && state.phase == Phase::BeginCombat && state.stack.is_empty() =>
        {
            let untapped = state.battlefield.iter().copied().find(|id| {
                let object = &state.objects[id];
                MYR.contains(&object.name.as_str()) && !object.tapped
            });
            let najeela =
                in_zone(state, &state.battlefield, "Najeela, the Blade-Blossom").expect("Najeela");
            match untapped {
                Some(myr) => GameAction::ActivateAbility {
                    source_id: myr,
                    ability_index: ability(state, myr, true),
                    payment_mode: CastPaymentMode::Auto,
                },
                None if state.players[0].mana_pool.total() >= 5 => GameAction::ActivateAbility {
                    source_id: najeela,
                    ability_index: ability(state, najeela, false),
                    payment_mode: CastPaymentMode::Auto,
                },
                None => GameAction::PassPriority,
            }
        }
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        WaitingFor::ManaPayment { .. } | WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        other => panic!("the Najeela drive has no answer to {other:?}"),
    };
    act(runner, action);
}

fn najeela_until(runner: &mut GameRunner, until: impl Fn(&GameState) -> bool) {
    for _ in 0..4000 {
        if until(runner.state()) {
            return;
        }
        najeela_step(runner);
    }
    panic!("the Najeela drive did not reach its stop");
}

/// CR 500.8 + CR 733.2a: Najeela's activation, paid by five Myr that Urtet ("At the beginning of
/// combat on your turn, untap each Myr you control.") untaps, repeats its combat while Sinister
/// Monolith drains P1 at each; the next beginning of combat offers the carried span and a take
/// ends the game.
#[test]
fn a_najeela_urtet_period_is_offered_at_its_next_combat_and_taken() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let mut runner = najeela_board(true, mode, db);
    najeela_until(&mut runner, |state| {
        is_offer(state) || combats_begun(state) > 6
    });
    let state = runner.state();
    let (span, count) = offer_of(state);
    assert_eq!(
        (span.source, span.reach, span.cause),
        (
            SpanSource::Carried(0),
            PeriodReach::Combat,
            NamingCause::LegalNow
        ),
        "{mode:?}"
    );
    assert_eq!(
        (state.phase, combats_begun(state)),
        (Phase::BeginCombat, 2),
        "{mode:?}"
    );
    let n = fixed(&count);
    assert_eq!(n, state.players[1].life as u32, "{mode:?}");
    take(&mut runner, n);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) },
        "{mode:?}"
    );
}

/// CR 302.6: without Urtet the Myr stay tapped after the first activation, so Najeela cannot be
/// activated at the second combat and nothing is offered.
#[test]
fn a_najeela_board_without_urtet_is_not_offered() {
    let db = shared_card_db().expect("card db");
    let mut runner = najeela_board(false, LoopDetectionMode::Interactive, db);
    najeela_until(&mut runner, |state| {
        is_offer(state) || state.phase == Phase::End
    });
    assert_eq!(
        combats_begun(runner.state()),
        2,
        "reach: Najeela was activated once"
    );
    assert!(!is_offer(runner.state()));
}

/// P0's precombat main with Archaeomancer ("When this creature enters, return target instant or
/// sorcery card from your graveyard to your hand."), Mnemonic Wall, eight Islands and `others` on
/// P0's battlefield, Time Warp and Ghostly Flicker in hand, and `library` Islands in P0's library.
fn warp_board(
    library: usize,
    others: &[&str],
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> GameRunner {
    warp_board_in(GameScenario::new(), library, others, mode, db)
}

/// [`warp_board`] in `scenario`.
fn warp_board_in(
    mut scenario: GameScenario,
    library: usize,
    others: &[&str],
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> GameRunner {
    scenario.at_phase(Phase::PreCombatMain);
    // Real Islands: a drawn card is a face Engine B reads.
    for _ in 0..library {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    scenario.with_library_top(P1, &["Island"; 25]);
    for name in ["Archaeomancer", "Mnemonic Wall"]
        .into_iter()
        .chain(["Island"; 8])
        .chain(others.iter().copied())
    {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Time Warp", Zone::Hand, db);
    scenario.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    runner
}

fn in_zone(state: &GameState, ids: &im::Vector<ObjectId>, name: &str) -> Option<ObjectId> {
    ids.iter()
        .copied()
        .find(|id| state.objects[id].name == name)
}

fn untapped_islands(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[id];
            object.controller == P0 && object.name == "Island" && !object.tapped
        })
        .count()
}

/// The turn-cycle period at P0's precombat main: Time Warp on P0, Ghostly Flicker on
/// Archaeomancer and Mnemonic Wall, Archaeomancer returning Time Warp and the Wall returning
/// Flicker; a discard keeps the two spells, and every other priority passes.
fn warp_step(runner: &mut GameRunner) {
    let state = runner.state();
    let hand = &state.players[0].hand;
    let action = match &state.waiting_for {
        WaitingFor::Priority { player }
            if *player == P0
                && state.active_player == P0
                && state.phase == Phase::PreCombatMain
                && state.stack.is_empty() =>
        {
            let warp = in_zone(state, hand, "Time Warp").filter(|_| untapped_islands(state) >= 8);
            let flicker = in_zone(state, hand, "Ghostly Flicker").filter(|_| {
                untapped_islands(state) >= 3
                    && in_zone(state, &state.players[0].graveyard, "Time Warp").is_some()
            });
            match warp.or(flicker) {
                Some(spell) => GameAction::CastSpell {
                    object_id: spell,
                    card_id: state.objects[&spell].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::default(),
                },
                None => GameAction::PassPriority,
            }
        }
        WaitingFor::TargetSelection { target_slots, .. } => {
            let mut targets: Vec<TargetRef> = Vec::new();
            for slot in target_slots {
                let pick = slot
                    .legal_targets
                    .iter()
                    .find(|target| **target == TargetRef::Player(P0))
                    .or_else(|| {
                        slot.legal_targets.iter().find(|target| {
                            matches!(target, TargetRef::Object(id)
                                if ["Archaeomancer", "Mnemonic Wall"].contains(&state.objects[id].name.as_str()))
                                && !targets.contains(target)
                        })
                    })
                    .cloned();
                targets.extend(pick);
            }
            GameAction::SelectTargets { targets }
        }
        WaitingFor::TriggerTargetSelection {
            target_slots,
            source_id,
            ..
        } => {
            let wanted = match source_id.map(|id| state.objects[&id].name.as_str()) {
                Some("Archaeomancer") => "Time Warp",
                _ => "Ghostly Flicker",
            };
            GameAction::SelectTargets {
                targets: target_slots
                    .iter()
                    .filter_map(|slot| {
                        slot.legal_targets
                            .iter()
                            .find(|target| matches!(target, TargetRef::Object(id) if state.objects[id].name == wanted))
                            .cloned()
                    })
                    .collect(),
            }
        }
        WaitingFor::OptionalEffectChoice { .. } => {
            GameAction::DecideOptionalEffect { accept: true }
        }
        WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
            cards: cards
                .iter()
                .copied()
                .filter(|id| state.objects[id].name == "Island")
                .take(*count)
                .collect(),
        },
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        WaitingFor::ManaPayment { .. } | WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        other => panic!("the Time Warp drive has no answer to {other:?}"),
    };
    act(runner, action);
}

fn warp_until(runner: &mut GameRunner, until: impl Fn(&GameState) -> bool) {
    for _ in 0..8000 {
        if until(runner.state()) {
            return;
        }
        warp_step(runner);
    }
    panic!("the Time Warp drive did not reach its stop");
}

/// P0's precombat-main priority with an empty stack, before any play this turn.
fn turn_window(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        && state.active_player == P0
        && state.phase == Phase::PreCombatMain
        && state.stack.is_empty()
        && state.players[0].hand.len() >= 2
        && in_zone(state, &state.players[0].hand, "Time Warp").is_some()
}

/// CR 402.2 + CR 514.1: the count before a repetition's cleanup would discard: each repetition
/// draws one card, and the window's turn reaches its cleanup holding the window's hand.
fn hand_term(state: &GameState) -> u32 {
    (8 - state.players[0].hand.len()) as u32
}

/// CR 504.1 + CR 704.5b: one draw a repetition, so the caster survives one per card left.
fn library_term(state: &GameState) -> u32 {
    state.players[0].library.len() as u32
}

/// CR 500.7 + CR 733.2a: Time Warp on its caster, returned each turn by Archaeomancer through
/// Ghostly Flicker, is offered at the next turn's window for the carried extra-turn span, counted
/// to its caster's library because each cleanup discard is a published decision (CR 514.1); a
/// take performs that many extra turns and empties the library.
#[test]
fn an_archaeomancer_time_warp_period_is_offered_its_library_term_and_taken() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let mut runner = warp_board(25, &[], mode, db);
    let turn = runner.state().turn_number;
    warp_until(&mut runner, |state| {
        is_offer(state) || state.turn_number > turn + 3
    });
    let state = runner.state().clone();
    let (span, count) = offer_of(&state);
    assert_eq!(
        (span.source, span.reach, span.cause),
        (
            SpanSource::Carried(0),
            PeriodReach::ExtraTurn,
            NamingCause::LegalNow
        ),
        "{mode:?}"
    );
    assert_eq!(state.turn_number, turn + 1, "{mode:?}");
    let n = fixed(&count);
    assert!(
        hand_term(&state) < library_term(&state),
        "reach: the hand term is the lesser"
    );
    assert_eq!(n, library_term(&state), "{mode:?}");
    assert_eq!(stated_until(&state), Some(3));

    take(&mut runner, n);
    let after = runner.state();
    let journal = &after.resolved_rules_journal;
    assert!(
        journal.next_command_ordinal().0 as usize > journal.entries().len(),
        "reach: the take retired entries of the turn it ended in"
    );
    assert!(
        journal
            .entries()
            .iter()
            .all(|entry| entry.retention() == JournalRetention::Turn),
        "the take keeps no action-scoped entry of the turn it ended in"
    );
    assert_eq!(
        (after.turn_number, after.active_player, after.phase),
        (state.turn_number + n, P0, Phase::PreCombatMain),
        "{mode:?}"
    );
    assert_eq!(after.players[0].library.len(), 0);
}

/// [`warp_step`], with Carpet of Flowers' trigger aimed at P1 and its mana taken as green.
fn carpet_warp_step(runner: &mut GameRunner) {
    let state = runner.state();
    let action = match &state.waiting_for {
        WaitingFor::TriggerTargetSelection {
            source_id: Some(source),
            ..
        } if state.objects[source].name == "Carpet of Flowers" => GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        },
        WaitingFor::ChooseManaColor { .. } => GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        },
        _ => return warp_step(runner),
    };
    act(runner, action);
}

fn carpet_warp_until(runner: &mut GameRunner, until: impl Fn(&GameState) -> bool) {
    for _ in 0..8000 {
        if until(runner.state()) {
            return;
        }
        carpet_warp_step(runner);
    }
    panic!("the Carpet of Flowers drive did not reach its stop");
}

type TurnPosition = (
    (u32, Phase, PlayerId),
    Vec<String>,
    Vec<String>,
    usize,
    Vec<String>,
    usize,
    Vec<i32>,
    Vec<(String, PlayerId, bool)>,
);

/// The turn, phase and active player, the stack's sources, P0's hand, library size, graveyard and
/// pool size, every life total, and each permanent with its controller and tapped state.
fn turn_position(state: &GameState) -> TurnPosition {
    let named = |ids: &mut dyn Iterator<Item = ObjectId>| {
        let mut names: Vec<String> = ids.map(|id| state.objects[&id].name.clone()).collect();
        names.sort();
        names
    };
    let mut battlefield: Vec<(String, PlayerId, bool)> = state
        .battlefield
        .iter()
        .map(|id| {
            let object = &state.objects[id];
            (object.name.clone(), object.controller, object.tapped)
        })
        .collect();
    battlefield.sort();
    let p0 = &state.players[0];
    (
        (state.turn_number, state.phase, state.active_player),
        named(&mut state.stack.iter().map(|entry| entry.source_id)),
        named(&mut p0.hand.iter().copied()),
        p0.library.len(),
        named(&mut p0.graveyard.iter().copied()),
        p0.mana_pool.total(),
        lives(state),
        battlefield,
    )
}

/// CR 500.7 + CR 733.2a: Carpet of Flowers ("At the beginning of each of your main phases, if you
/// haven't added mana with this ability this turn, you may add X mana of any one color, where X is
/// the number of Islands target opponent controls.") reads "this turn", so every extra turn asks it
/// at its first main phase alike: the Time Warp period beside it is offered, and a take is that
/// many turns played by hand. The board without Carpet of Flowers is offered and taken the same.
#[test]
fn an_archaeomancer_time_warp_period_with_carpet_of_flowers_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    for others in [&["Carpet of Flowers"][..], &[]] {
        let board = |mode| {
            let mut scenario = GameScenario::new();
            for _ in 0..2 {
                scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
            }
            warp_board_in(scenario, 25, others, mode, db)
        };
        let mut runner = board(LoopDetectionMode::Interactive);
        let turn = runner.state().turn_number;
        let carpet = !others.is_empty();
        if carpet {
            carpet_warp_until(&mut runner, |state| {
                turn_window(state) && state.turn_number == turn + 1
            });
            assert!(
                !runner
                    .state()
                    .triggered_abilities_added_mana_this_turn
                    .is_empty(),
                "reach: Carpet of Flowers added mana in the turn before the offer"
            );
        }
        carpet_warp_until(&mut runner, |state| {
            is_offer(state) || state.turn_number > turn + 3
        });
        let offered = runner.state().clone();
        let (span, count) = offer_of(&offered);
        assert_eq!(span.reach, PeriodReach::ExtraTurn, "{others:?}");
        if carpet {
            assert_eq!(offered.turn_number, turn + 2, "reach: the turn after");
        }
        let n = fixed(&count);
        assert_eq!(
            (n, library_term(&offered)),
            if carpet { (23, 23) } else { (24, 24) },
            "CR 514.1: the cleanup discard is answered, so the library bounds the count"
        );

        let mut by_hand = board(LoopDetectionMode::Off);
        carpet_warp_until(&mut by_hand, |state| {
            state.turn_number == offered.turn_number + n
                && state.phase == Phase::PreCombatMain
                && state.stack.len() == offered.stack.len()
                && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        });

        take(&mut runner, n);
        let after = runner.state();
        assert!(matches!(after.waiting_for, WaitingFor::Priority { player } if player == P0));
        assert!(after.players[0].library.is_empty() && eliminated(after).is_empty());
        assert_eq!(
            turn_position(after),
            turn_position(by_hand.state()),
            "{others:?}"
        );
    }
}

/// CR 402.2 + CR 514.1 + CR 733.2a: with Reliquary Tower ("You have no maximum hand size.") the
/// Time Warp period keeps every card it draws; without it, each cleanup discards down to seven.
/// Both are offered to the caster's library, and a take past seven cards is that many turns played
/// by hand.
#[test]
fn an_archaeomancer_time_warp_period_whose_hand_passes_seven_cards_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    for (others, kept) in [(&["Reliquary Tower"][..], true), (&[], false)] {
        let mut runner = warp_board(25, others, LoopDetectionMode::Interactive, db);
        let turn = runner.state().turn_number;
        warp_until(&mut runner, |state| {
            is_offer(state) || state.turn_number > turn + 3
        });
        let offered = runner.state().clone();
        let n = fixed(&offer_of(&offered).1);
        assert_eq!((n, library_term(&offered)), (24, 24), "{others:?}");

        let mut by_hand = warp_board(25, others, LoopDetectionMode::Off, db);
        warp_until(&mut by_hand, |state| {
            state.turn_number == offered.turn_number + n
                && state.phase == Phase::PreCombatMain
                && state.stack.len() == offered.stack.len()
                && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        });

        take(&mut runner, n);
        let after = runner.state();
        assert_eq!(after.players[0].hand.len() > 8, kept, "{others:?}");
        assert_eq!(
            turn_position(after),
            turn_position(by_hand.state()),
            "{others:?}"
        );
    }
}

/// CR 504.1 + CR 704.5b: when the library binds, the offer stops at the caster's last card, because
/// a further repetition would lose the game by drawing from an empty library.
#[test]
fn an_archaeomancer_time_warp_take_stops_at_its_casters_last_card_when_the_library_binds() {
    let db = shared_card_db().expect("card db");
    let mut runner = warp_board(4, &[], LoopDetectionMode::Interactive, db);
    let turn = runner.state().turn_number;
    warp_until(&mut runner, |state| {
        is_offer(state) || state.turn_number > turn + 3
    });
    let state = runner.state().clone();
    let n = fixed(&offer_of(&state).1);
    assert!(
        library_term(&state) < hand_term(&state),
        "reach: the library binds"
    );
    assert_eq!(n, library_term(&state));
    let events = take(&mut runner, n);
    let after = runner.state();
    assert!(eliminated(after).is_empty());
    assert!(after.players[0].library.is_empty());
    assert_eq!(
        after.players[0].turns_taken,
        state.players[0].turns_taken + n
    );
    assert!(!matches!(after.waiting_for, WaitingFor::GameOver { .. }));
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::GameOver { .. })));
}

/// CR 504.1 + CR 704.5b: on three seats the offer also stops at the caster's last card, because a
/// further repetition would lose the game by drawing from an empty library.
#[test]
fn an_archaeomancer_time_warp_take_on_three_seats_stops_at_its_casters_last_card() {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.with_library_top(P2, &["Island"; 25]);
    let mut runner = warp_board_in(scenario, 4, &[], LoopDetectionMode::Interactive, db);
    let turn = runner.state().turn_number;
    warp_until(&mut runner, |state| {
        is_offer(state) || state.turn_number > turn + 3
    });
    let state = runner.state().clone();
    let n = fixed(&offer_of(&state).1);
    assert!(
        library_term(&state) < hand_term(&state),
        "reach: the library binds"
    );
    assert_eq!(n, library_term(&state));
    let events = take(&mut runner, n);
    let after = runner.state();
    assert!(eliminated(after).is_empty());
    assert!(eliminations(&events).is_empty());
    assert!(after.players[0].library.is_empty());
    assert_eq!(
        after.players[0].turns_taken,
        state.players[0].turns_taken + n
    );
    assert!(!matches!(after.waiting_for, WaitingFor::GameOver { .. }));
}

/// Drives the Time Warp board declining every offer until `turns` turns pass or the game ends; the
/// window state and offered count at each of P0's turn windows.
fn warp_windows(
    library: usize,
    others: &[&str],
    turns: u32,
    db: &CardDatabase,
) -> Vec<(GameState, Option<u32>)> {
    let mut runner = warp_board(library, others, LoopDetectionMode::Interactive, db);
    let start = runner.state().turn_number;
    let mut windows: Vec<(GameState, Option<u32>)> = Vec::new();
    for _ in 0..20_000 {
        let state = runner.state();
        if state.turn_number > start + turns
            || matches!(state.waiting_for, WaitingFor::GameOver { .. })
        {
            return windows;
        }
        let seen = windows
            .last()
            .is_some_and(|(window, _)| window.turn_number == state.turn_number);
        if is_offer(state) {
            let count = fixed(&offer_of(state).1);
            let mut window = state.clone();
            window.waiting_for = WaitingFor::Priority { player: P0 };
            windows.push((window, Some(count)));
            act(&mut runner, GameAction::DeclineShortcut);
            continue;
        }
        if turn_window(state) && !seen {
            windows.push((state.clone(), None));
        }
        warp_step(&mut runner);
    }
    panic!("the Time Warp drive did not end");
}

/// CR 514.1 + CR 704.5b + CR 733.2a: at every window of both libraries' drives an offer suggests
/// the library term, recorded cleanup discards included: each discard is a published decision, so
/// only a draw from an empty library ends the replayable span.
#[test]
fn every_archaeomancer_window_is_offered_its_library_term() {
    let db = shared_card_db().expect("card db");
    for (library, expected) in [
        (25, (17..=24).rev().collect::<Vec<u32>>()),
        (4, vec![3, 2, 1]),
    ] {
        let windows = warp_windows(library, &[], 8, db);
        let mut discarded_windows = 0;
        for (state, count) in &windows[1..] {
            // An Island reaches P0's graveyard on this board only by a cleanup discard.
            discarded_windows += usize::from(
                state.players[0]
                    .graveyard
                    .iter()
                    .any(|id| state.objects[id].name == "Island"),
            );
            let term = library_term(state);
            assert_eq!(
                *count,
                (term >= 1).then_some(term),
                "{library} cards, turn {}",
                state.turn_number
            );
        }
        assert_eq!(
            windows
                .iter()
                .filter_map(|(_, count)| *count)
                .collect::<Vec<_>>(),
            expected,
            "{library} cards"
        );
        if library == 25 {
            assert!(
                discarded_windows > 0,
                "reach: a window past a recorded discard"
            );
        }
    }
}

/// A board whose turns come round naturally: Grizzly Bears and two Islands, or Time Sieve with five
/// Islands and Thopter Assembly in hand, too few Islands to cast it.
fn natural_board(sieve: bool, db: &CardDatabase) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..25 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    scenario.with_library_top(P1, &["Island"; 25]);
    let (permanents, islands) = if sieve {
        (["Time Sieve"].as_slice(), 5)
    } else {
        (["Grizzly Bears"].as_slice(), 2)
    };
    for name in permanents
        .iter()
        .copied()
        .chain(std::iter::repeat_n("Island", islands))
    {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    if sieve {
        scenario.add_real_card(P0, "Thopter Assembly", Zone::Hand, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    runner
}

/// CR 500.7 + CR 733.2a: a board whose turns come round naturally is never offered, and a triple
/// of P0's precombat-main windows is refused by the cover, since the other player's turn and draw
/// came between its frames.
#[test]
fn natural_turn_boards_are_refused_at_every_window() {
    let db = shared_card_db().expect("card db");
    for sieve in [false, true] {
        let mut runner = natural_board(sieve, db);
        let start = runner.state().turn_number;
        let mut windows: Vec<GameState> = Vec::new();
        while runner.state().turn_number <= start + 6 {
            let state = runner.state();
            assert!(
                !is_offer(state),
                "{sieve}: offered at turn {}",
                state.turn_number
            );
            if state.active_player == P0
                && state.phase == Phase::PreCombatMain
                && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
                && windows
                    .last()
                    .is_none_or(|seen| seen.turn_number != state.turn_number)
            {
                windows.push(state.clone());
            }
            let action = match &runner.state().waiting_for {
                WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
                    cards: cards.iter().copied().take(*count).collect(),
                },
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                _ => GameAction::PassPriority,
            };
            act(&mut runner, action);
        }
        assert!(windows.len() >= 3, "reach: {sieve} takes its turns");
        for frames in windows.windows(3) {
            let verdict = certify_object_growth_frames_for_tests(
                [&frames[0], &frames[1], &frames[2]],
                &[],
                P0,
            );
            assert!(!verdict.certifies(), "{sieve}: {verdict:?}");
        }
    }
}

/// The Time Warp board's turn windows after its first, with `others` on every battlefield.
fn warp_frames(others: &[&str], db: &CardDatabase) -> [GameState; 3] {
    let mut runner = warp_board(25, &[], LoopDetectionMode::Off, db);
    let turn = runner.state().turn_number;
    let mut frame = |turn: u32| {
        warp_until(&mut runner, |state| {
            state.turn_number == turn && turn_window(state)
        });
        runner.state().clone()
    };
    let mut frames = [frame(turn + 1), frame(turn + 2), frame(turn + 3)];
    for name in others {
        place_on_all(&mut frames, name, db);
    }
    frames
}

/// The object-growth certification of the Time Warp board's three frames, its two spells cast.
fn warp_verdict(frames: &[GameState; 3]) -> ObjectGrowthVerdict {
    let casts = ["Time Warp", "Ghostly Flicker"].map(|name| {
        frames[0]
            .objects
            .iter()
            .find(|(_, object)| object.name == name)
            .map(|(id, _)| *id)
            .expect(name)
    });
    certify_object_growth_frames_for_tests([&frames[0], &frames[1], &frames[2]], &casts, P0)
}

/// CR 500.7 + CR 733.2a: the turn the Time Warp period grows is read by Deathleaper, Terror
/// Weapon's "Creatures you control that entered this turn have double strike.", so the turn-cycle
/// cover refuses those frames beside it and admits them without.
#[test]
fn the_turn_cycle_cover_refuses_a_grown_turn_a_live_static_reads() {
    let db = shared_card_db().expect("card db");
    let frames = warp_frames(&[], db);
    assert!(
        !loop_states_equal_modulo_resources(&frames[0], &frames[1]),
        "reach: the comparand refuses the grown turn"
    );
    assert_eq!(
        warp_verdict(&frames),
        ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::TurnCycle))
    );
    let verdict = warp_verdict(&warp_frames(&["Deathleaper, Terror Weapon"], db));
    assert!(!verdict.certifies(), "{verdict:?}");
}

/// CR 400.7 + CR 733.2a: an object that entered during the first frame's turn and not since stands
/// in a different relation to the next frame's turn, so the turn-cycle cover refuses the frames.
#[test]
fn the_turn_cycle_cover_refuses_a_turn_stamp_whose_relation_moved() {
    let db = shared_card_db().expect("card db");
    let mut frames = warp_frames(&[], db);
    let turn = frames[0].turn_number;
    let archaeomancer = frames[0]
        .objects
        .iter()
        .find(|(_, object)| object.name == "Archaeomancer")
        .map(|(id, _)| *id)
        .expect("Archaeomancer");
    frames[0]
        .objects
        .get_mut(&archaeomancer)
        .expect("Archaeomancer")
        .entered_battlefield_turn = Some(turn);
    let verdict = warp_verdict(&frames);
    assert!(!verdict.certifies(), "{verdict:?}");
}

/// CR 702.143a + CR 733.2a: Cosmic Intervention foretold during the first frame's turn becomes
/// castable by the next frame's, so the turn-cycle cover refuses the frames; foretold a turn
/// earlier, it is castable in every frame and the frames are admitted.
#[test]
fn the_turn_cycle_cover_refuses_a_foretold_card_whose_castability_moved() {
    let db = shared_card_db().expect("card db");
    let verdict = |turns_before_first_frame: u32| {
        let mut frames = warp_frames(&["Cosmic Intervention"], db);
        let turn_foretold = frames[0].turn_number - turns_before_first_frame;
        let card = frames[0]
            .objects
            .iter()
            .find(|(_, object)| object.name == "Cosmic Intervention")
            .map(|(id, _)| *id)
            .expect("Cosmic Intervention");
        let cost = effective_foretell_cost(&frames[0], card).expect("foretell cost");
        for frame in &mut frames {
            remove_from_zone(frame, card, Zone::Battlefield, P0);
            add_to_zone(frame, card, Zone::Exile, P0);
            let object = frame.objects.get_mut(&card).expect("Cosmic Intervention");
            object.zone = Zone::Exile;
            object.entered_battlefield_turn = None;
            object.foretold = true;
            object.face_down = true;
            object.casting_permissions = vec![CastingPermission::Foretold {
                cost: cost.clone(),
                turn_foretold,
            }];
        }
        warp_verdict(&frames)
    };
    assert_eq!(
        verdict(1),
        ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::TurnCycle)),
        "reach: an unmoved castability is admitted"
    );
    let moved = verdict(0);
    assert!(!moved.certifies(), "{moved:?}");
}

/// The Altar + Gravecrawler + Genesis Chamber board in `mode` with Mayhem Devil ("Whenever a
/// player sacrifices a permanent, this creature deals 1 damage to any target.") and `damaged`
/// under `controller`, driven with the Devil aimed at `damaged` until its period is offered.
fn altar_devil_offered(
    mode: LoopDetectionMode,
    controller: PlayerId,
    damaged: &str,
    db: &CardDatabase,
) -> (GameRunner, ObjectId) {
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    runner.state_mut().loop_detection = mode;
    place(runner.state_mut(), P0, "Genesis Chamber", db);
    place(runner.state_mut(), P0, "Mayhem Devil", db);
    let damaged = place(runner.state_mut(), controller, damaged, db);
    let aims = |action: &GameAction| {
        i32::from(matches!(
            action,
            GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) } if *id == damaged
        ))
    };
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action)
            + chooses_color(ManaType::Black)(action)
            + 8 * aims(action)
    };
    for _ in 0..4 {
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    assert!(
        is_offer(runner.state()),
        "{mode:?}: no offer with the Devil aimed at {}",
        runner.state().objects[&damaged].name
    );
    (runner, damaged)
}

/// CR 702.12b + CR 120.3e: the damage Mayhem Devil marks each cycle on the proposer's own
/// Darksteel Myr (indestructible) never destroys it, so the period is offered at the budget, and
/// its take performs the cycles, marking the damage with the Myr tokens it makes, and shows the
/// Tokens badge (CR 733.2a).
#[test]
fn a_period_damaging_an_indestructible_permanent_is_offered_and_performed() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let (mut runner, myr) = altar_devil_offered(mode, P0, "Darksteel Myr", db);
    let state = runner.state();
    assert!(state.objects[&myr].has_keyword(&Keyword::Indestructible));
    assert_eq!(offered_fixed(state), 1000, "{mode:?}");
    let (damage, made) = (
        state.objects[&myr].damage_marked(Reader::Outside),
        tokens(state, P0).len(),
    );
    assert!(damage > 0, "{mode:?}: the hand-driven cycle marked damage");
    take(&mut runner, 1000);
    let state = runner.state();
    assert_eq!(state.objects[&myr].zone, Zone::Battlefield, "{mode:?}");
    assert_eq!(
        state.objects[&myr].damage_marked(Reader::Outside),
        damage + 1000,
        "{mode:?}"
    );
    assert_eq!(tokens(state, P0).len(), made + 1000, "{mode:?}");
    assert!(marks_tokens(state, P0), "{mode:?}");
}

/// CR 120.3e + CR 704.5g + CR 603.3d: the damage Mayhem Devil marks each cycle on an opponent's
/// Steel Wall (0/4) destroys it in the third further cycle, after which the Devil's recorded target
/// is gone, so the offer is 3 and the take of 3 puts the wall in P1's graveyard.
#[test]
fn a_period_damaging_an_opponents_permanent_is_performed() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let (mut runner, wall) = altar_devil_offered(mode, P1, "Steel Wall", db);
    let state = runner.state();
    let made = tokens(state, P0).len();
    assert_eq!(
        state.objects[&wall].damage_marked(Reader::Outside),
        1,
        "{mode:?}"
    );
    assert_eq!(offered_fixed(state), 3, "{mode:?}");
    let points = announced_points(state);
    assert_eq!(points.len(), 1, "{points:?}");
    assert_eq!(points[0].0, "Mayhem Devil");
    take(&mut runner, 3);
    let state = runner.state();
    assert_eq!(state.objects[&wall].zone, Zone::Graveyard, "{mode:?}");
    assert_eq!(tokens(state, P0).len(), made + 3, "{mode:?}");
}

/// CR 704.5g + CR 120.6 + CR 733.2a: under the proposer's own Zilortha, Strength Incarnate (7/3,
/// "Lethal damage dealt to creatures you control is determined by their power rather than their
/// toughness.") the damage Mayhem Devil marks on Zilortha destroys it at 7, so with 1 marked the
/// offer is 6 and its take puts Zilortha in the graveyard. The board's other cards: Phyrexian
/// Altar ("Sacrifice a creature: Add one mana of any color."), Gravecrawler ("You may cast this
/// card from your graveyard as long as you control a Zombie.") and Genesis Chamber ("Whenever a
/// nontoken creature enters, if this artifact is untapped, that creature's controller creates a
/// 1/1 colorless Myr artifact creature token.").
#[test]
fn a_period_damaging_the_proposers_zilortha_ends_at_its_power_lethal_damage() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let (mut runner, zilortha) = altar_devil_offered(mode, P0, "Zilortha, Strength Incarnate", db);
    let state = runner.state();
    let made = tokens(state, P0).len();
    assert_eq!(
        state.objects[&zilortha].damage_marked(Reader::Outside),
        1,
        "{mode:?}"
    );
    assert_eq!(offered_fixed(state), 6, "{mode:?}");
    take(&mut runner, 6);
    let state = runner.state();
    assert_eq!(state.objects[&zilortha].zone, Zone::Graveyard, "{mode:?}");
    assert_eq!(tokens(state, P0).len(), made + 6, "{mode:?}");
}

fn treasures(state: &GameState) -> usize {
    tokens(state, P0)
        .into_iter()
        .filter(|id| state.objects[id].name == "Treasure")
        .count()
}

/// [`charger_board`] with no Mountains, Old Gnawbone ("Whenever a creature you control deals
/// combat damage to a player, create that many Treasure tokens.") able to attack, and seven
/// Treasures; the Charger and Old Gnawbone.
fn charger_gnawbone_board(
    umbra: bool,
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    let (mut runner, charger) =
        charger_board(0, umbra, &["Old Gnawbone"], LoopDetectionMode::Off, db);
    let state = runner.state_mut();
    let gnawbone = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Old Gnawbone")
        .expect("Old Gnawbone");
    let before = state.turn_number.saturating_sub(1);
    let object = state.objects.get_mut(&gnawbone).expect("Old Gnawbone");
    object.entered_battlefield_turn = Some(before);
    object.summoning_sick = false;
    crate::loop_period_remade_token_source::make_treasures(state, P0, 7);
    state.loop_detection = mode;
    (runner, charger, gnawbone)
}

/// CR 500.8 + CR 111.7: Hellkite Charger wearing Bear Umbra deals 7, so Old Gnawbone makes again
/// the seven Treasures that paid its trigger, and the carried combat span is offered at the next
/// combat's trigger, counted to P1's lethal crossing, and taken.
#[test]
fn a_hellkite_charger_period_paid_by_remade_treasures_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let (mut runner, charger, _) = charger_gnawbone_board(true, mode, db);
    charger_until(
        &mut runner,
        charger,
        |_| true,
        |state| is_offer(state) || combats_begun(state) > 6,
    );
    let state = runner.state();
    let (span, count) = offer_of(state);
    assert_eq!(
        (span.source, span.reach),
        (SpanSource::Carried(0), PeriodReach::Combat),
        "{mode:?}"
    );
    assert_eq!(combats_begun(state), 2, "{mode:?}");
    let life = state.players[1].life;
    assert_eq!(fixed(&count), ((life + 6) / 7) as u32, "{mode:?}");
    assert_eq!(treasures(state), 7, "{mode:?}");

    take(&mut runner, 3);
    let state = runner.state();
    assert_eq!(state.players[1].life, life - 21, "{mode:?}");
    assert_eq!(treasures(state), 7, "{mode:?}");
    assert_eq!(combats_begun(state), 5, "{mode:?}");
}

/// CR 602.2 + CR 733.2a: without Bear Umbra and with Old Gnawbone attacking beside it, each combat
/// makes more Treasures than it spends. Set apart from the Treasures it makes again, the ones it
/// nets are never activated in the period and the combat history it grows is read by no live
/// surface, so the carried combat span is offered.
#[test]
fn a_carried_period_that_nets_treasures_is_offered() {
    let db = shared_card_db().expect("card db");
    let (mut runner, charger, gnawbone) =
        charger_gnawbone_board(false, LoopDetectionMode::Interactive, db);
    for _ in 0..4000 {
        let state = runner.state();
        if is_offer(state) || combats_begun(state) > 5 {
            break;
        }
        match &state.waiting_for {
            WaitingFor::DeclareAttackers { player, .. } if *player == P0 => act(
                &mut runner,
                GameAction::DeclareAttackers {
                    attacks: [charger, gnawbone]
                        .map(|attacker| (attacker, AttackTarget::Player(P1)))
                        .to_vec(),
                    bands: vec![],
                },
            ),
            _ => charger_step(&mut runner, charger, true),
        }
    }
    let state = runner.state();
    assert!(is_offer(state), "{:?}", carried_verdicts(state));
    assert_eq!(
        (combats_begun(state), treasures(state)),
        (2, 12),
        "reach: offered in the second combat"
    );
}

/// The mana Aggravated Assault's {3}{R}{R} costs.
const ASSAULT_COST: usize = 5;

/// How the Aggravated Assault drive pays {3}{R}{R}.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AssaultPay {
    /// The engine pays at the mana payment.
    Engine,
    /// Mana sources are activated one at a time until the pool pays.
    Hand,
}

/// What stands beside Aggravated Assault on P0's battlefield; `aura` is on `attacker`.
#[derive(Clone, Copy, Debug)]
struct AssaultBoard<'a> {
    others: &'a [&'a str],
    attacker: &'a str,
    aura: Option<&'a str>,
    mountains: usize,
    treasures: u32,
}

/// The Aggravated Assault drive: what it plays with, and the activations it has made.
#[derive(Clone, Copy, Debug)]
struct AssaultDrive {
    assault: ObjectId,
    attacker: ObjectId,
    pay: AssaultPay,
    /// The combats begun when Aggravated Assault was last activated.
    activated_at: Option<u32>,
    activations: u32,
}

/// P0 at `phase` with Aggravated Assault ("{3}{R}{R}: Untap all creatures you control. After this
/// main phase, there is an additional combat phase followed by an additional main phase. Activate
/// only as a sorcery.") and `board`, each permanent there since before the turn; P1 at 200 life
/// with no creatures. Detection is off until the board stands.
fn assault_board(
    board: AssaultBoard,
    phase: Phase,
    pay: AssaultPay,
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> (GameRunner, AssaultDrive) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    scenario.with_life(P1, 200);
    scenario.with_library_top(P0, &["Island"; 25]);
    scenario.with_library_top(P1, &["Island"; 25]);
    let assault = scenario.add_real_card(P0, "Aggravated Assault", Zone::Battlefield, db);
    let mut permanents: Vec<ObjectId> = board
        .others
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let attacker = scenario.add_real_card(P0, board.attacker, Zone::Battlefield, db);
    permanents.push(attacker);
    for _ in 0..board.mountains {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    let before = state.turn_number.saturating_sub(1);
    for id in permanents {
        let object = state.objects.get_mut(&id).expect("placed");
        object.entered_battlefield_turn = Some(before);
        object.summoning_sick = false;
    }
    if let Some(aura) = board.aura {
        let aura = place(state, P0, aura, db);
        attach_to(state, aura, attacker);
    }
    if board.treasures > 0 {
        crate::loop_period_remade_token_source::make_treasures(state, P0, board.treasures);
    }
    state.loop_detection = mode;
    let drive = AssaultDrive {
        assault,
        attacker,
        pay,
        activated_at: None,
        activations: 0,
    };
    (runner, drive)
}

/// P0's priority in a main phase of their own turn with an empty stack.
fn assault_window(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        && state.active_player == P0
        && matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
        && state.stack.is_empty()
}

fn untapped_mana_sources(state: &GameState) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.controller == P0
                && !object.tapped
                && object.abilities.iter().any(is_mana_ability)
        })
        .collect()
}

/// One action of Aggravated Assault's period: activate it once per main phase when P0's untapped
/// mana sources and pool cover its cost, attack P1 with the attacker whenever it is untapped,
/// take every mana as red, keep trigger order, and pass every other priority.
fn assault_step(runner: &mut GameRunner, drive: &mut AssaultDrive) {
    let action = assault_action(runner.state(), drive);
    act(runner, action);
}

/// The Assault drive's next action at `state`.
fn assault_action(state: &GameState, drive: &mut AssaultDrive) -> GameAction {
    match &state.waiting_for {
        WaitingFor::Priority { .. } if assault_window(state) => {
            let combats = combats_begun(state);
            let sources = untapped_mana_sources(state);
            let pool = state.players[0].mana_pool.total();
            if drive.activated_at == Some(combats) || sources.len() + pool < ASSAULT_COST {
                GameAction::PassPriority
            } else if drive.pay == AssaultPay::Hand && pool < ASSAULT_COST {
                GameAction::ActivateAbility {
                    source_id: sources[0],
                    ability_index: ability(state, sources[0], true),
                    payment_mode: CastPaymentMode::Auto,
                }
            } else {
                drive.activated_at = Some(combats);
                drive.activations += 1;
                GameAction::ActivateAbility {
                    source_id: drive.assault,
                    ability_index: ability(state, drive.assault, false),
                    payment_mode: CastPaymentMode::Auto,
                }
            }
        }
        WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
        WaitingFor::ChooseManaColor { .. } => GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        },
        WaitingFor::DeclareAttackers { player, .. }
            if *player == P0 && !state.objects[&drive.attacker].tapped =>
        {
            GameAction::DeclareAttackers {
                attacks: vec![(drive.attacker, AttackTarget::Player(P1))],
                bands: vec![],
            }
        }
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        other => panic!("the Assault drive has no answer to {other:?}"),
    }
}

/// Drives Aggravated Assault's period until `until` holds.
fn assault_until(
    runner: &mut GameRunner,
    drive: &mut AssaultDrive,
    until: impl Fn(&GameState) -> bool,
) {
    for _ in 0..4000 {
        if until(runner.state()) {
            return;
        }
        assault_step(runner, drive);
    }
    panic!("the Assault drive did not reach its stop");
}

/// What a cycle of Aggravated Assault's period moves or leaves as it found it: P1's life, P0's
/// Treasures, the phase, the combats begun, P0's pool, the stack, and the tapped permanents.
type AssaultFrame = (i32, usize, Phase, u32, usize, usize, Vec<String>);

fn assault_frame(state: &GameState) -> AssaultFrame {
    let mut tapped: Vec<String> = state
        .battlefield
        .iter()
        .filter(|id| state.objects[*id].tapped)
        .map(|id| state.objects[id].name.clone())
        .collect();
    tapped.sort();
    (
        state.players[1].life,
        treasures(state),
        state.phase,
        combats_begun(state),
        state.players[0].mana_pool.total(),
        state.stack.len(),
        tapped,
    )
}

/// The offer standing at `state` is the carried combat span of a play legal again, on the
/// recorded road; the count it suggests.
fn carried_combat_offer(state: &GameState, case: &str) -> u32 {
    let (span, count) = offer_of(state);
    assert_eq!(
        (span.source, span.reach, span.cause),
        (
            SpanSource::Carried(0),
            PeriodReach::Combat,
            NamingCause::LegalNow
        ),
        "{case}"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
        "{case}"
    );
    fixed(&count)
}

/// CR 500.8 + CR 120.2a + CR 733.2a: in the combat Aggravated Assault adds, Spined Wurm deals 5
/// combat damage and Old Gnawbone ("Whenever a creature you control deals combat damage to a
/// player, create that many Treasure tokens.") makes again the five Treasures ("{T}, Sacrifice this
/// token: Add one mana of any color.") the activation spent. The carried span is offered once the
/// cycle has come round, counted to P1's lethal crossing (CR 704.5a), and a take leaves what its
/// cycles driven by hand leave.
#[test]
fn an_aggravated_assault_period_paid_by_the_treasures_its_combat_makes_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    let board = AssaultBoard {
        others: &["Old Gnawbone"],
        attacker: "Spined Wurm",
        aura: None,
        mountains: 0,
        treasures: 5,
    };
    let mode = LoopDetectionMode::Interactive;
    for pay in [AssaultPay::Engine, AssaultPay::Hand] {
        // CR 505.1a: every added main phase is a postcombat main, so a period begun in the
        // precombat main first comes round to the phase it resumes in one cycle later.
        for (phase, combats) in [(Phase::PreCombatMain, 2), (Phase::PostCombatMain, 1)] {
            let case = format!("{mode:?}, {pay:?}, from {phase:?}");
            let (mut runner, mut drive) = assault_board(board, phase, pay, mode, db);
            assault_until(&mut runner, &mut drive, |state| {
                is_offer(state) || combats_begun(state) > 6
            });
            let state = runner.state().clone();
            let n = carried_combat_offer(&state, &case);
            let life = state.players[1].life;
            assert_eq!(
                assault_frame(&state),
                (
                    life,
                    5,
                    Phase::PostCombatMain,
                    combats,
                    0,
                    0,
                    vec!["Spined Wurm".to_string()]
                ),
                "{case}"
            );
            assert_eq!(n, ((life + 4) / 5) as u32, "{case}");

            let cycles = assault_frame(&taken(&state, 3));
            assert_eq!(
                cycles,
                (
                    life - 15,
                    5,
                    Phase::PostCombatMain,
                    combats + 3,
                    0,
                    0,
                    vec!["Spined Wurm".to_string()]
                ),
                "{case}"
            );
            let mut by_hand = GameRunner::from_state(state);
            act(&mut by_hand, GameAction::DeclineShortcut);
            by_hand.state_mut().loop_detection = LoopDetectionMode::Off;
            let mut hand_drive = AssaultDrive {
                activated_at: None,
                ..drive
            };
            assault_until(&mut by_hand, &mut hand_drive, |state| {
                combats_begun(state) == combats + 3 && assault_window(state)
            });
            assert_eq!(cycles, assault_frame(by_hand.state()), "{case}");

            let events = take(&mut runner, n);
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::GameOver { winner: Some(P0) },
                "{case}"
            );
            assert!(
                events.contains(&GameEvent::GameOver { winner: Some(P0) }),
                "{case}"
            );
        }
    }
}

/// CR 500.8 + CR 701.26b + CR 733.2a: Aggravated Assault paid by a population untapped each
/// period — five Mountains by Bear Umbra's granted trigger ("Whenever this creature attacks, untap
/// all lands you control."), or five Birds of Paradise ("{T}: Add one mana of any color.") by
/// Aggravated Assault itself — is offered at its second combat, counted to P1's lethal crossing
/// (CR 704.5a), and a take ends the game.
#[test]
fn an_aggravated_assault_period_paid_by_a_population_it_untaps_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    let boards = [
        (
            AssaultBoard {
                others: &[],
                attacker: "Spined Wurm",
                aura: Some("Bear Umbra"),
                mountains: 5,
                treasures: 0,
            },
            7,
        ),
        (
            AssaultBoard {
                others: &["Birds of Paradise"; 5],
                attacker: "Spined Wurm",
                aura: None,
                mountains: 0,
                treasures: 0,
            },
            5,
        ),
    ];
    for (board, power) in boards {
        let mode = LoopDetectionMode::Interactive;
        for pay in [AssaultPay::Engine, AssaultPay::Hand] {
            let case = format!("{board:?}, {mode:?}, {pay:?}");
            let (mut runner, mut drive) = assault_board(board, Phase::PreCombatMain, pay, mode, db);
            assault_until(&mut runner, &mut drive, |state| {
                is_offer(state) || combats_begun(state) > 6
            });
            let state = runner.state();
            let n = carried_combat_offer(state, &case);
            assert_eq!(combats_begun(state), 2, "{case}");
            assert_eq!(
                state.objects[&drive.attacker].power(Reader::Outside),
                Some(power),
                "{case}"
            );
            assert_eq!(
                n,
                ((state.players[1].life + power - 1) / power) as u32,
                "{case}"
            );

            let events = take(&mut runner, n);
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::GameOver { winner: Some(P0) },
                "{case}"
            );
            assert!(
                events.contains(&GameEvent::GameOver { winner: Some(P0) }),
                "{case}"
            );
        }
    }
}

/// Adds to `verdicts` the confirmer's verdicts on the carried spans at `state`, at the first
/// main-phase window of each combat that has any.
fn gather_carried_verdicts(
    state: &GameState,
    gathered_at: &mut u32,
    verdicts: &mut Vec<Result<Vec<String>, OfferRefusal>>,
) {
    if assault_window(state) && combats_begun(state) > *gathered_at {
        let at_window = carried_verdicts(state);
        if !at_window.is_empty() {
            *gathered_at = combats_begun(state);
            verdicts.extend(at_window);
        }
    }
}

/// A card of P0's that the period never uses: its name, its zone, and whether it stands tapped.
#[derive(Clone, Copy, Debug)]
struct Idle(&'static str, Zone, bool);

/// Puts `card` in its zone under P0, a permanent there since before the turn.
fn place_idle(state: &mut GameState, Idle(name, zone, tapped): Idle, db: &CardDatabase) {
    let before = state.turn_number.saturating_sub(1);
    // CR 113.6: a card bound for another zone is created there, never on the battlefield where its
    // static abilities function.
    let id = if zone == Zone::Battlefield {
        place(state, P0, name, db)
    } else {
        let face = db.get_face_by_name(name).expect("card in fixture");
        let id = engine::game::deck_loading::create_object_from_card_face(state, face, P0);
        remove_from_zone(state, id, Zone::Library, P0);
        add_to_zone(state, id, zone, P0);
        id
    };
    let object = state.objects.get_mut(&id).expect("placed");
    object.zone = zone;
    object.tapped = tapped;
    object.entered_battlefield_turn = (zone == Zone::Battlefield).then_some(before);
    object.summoning_sick = false;
}

/// CR 113.6: Cryptolith Rite ("Creatures you control have \"{T}: Add one mana of any color.\"")
/// grants Walking Corpse a mana ability only from the battlefield.
#[test]
fn an_idle_card_off_the_battlefield_grants_nothing() {
    let db = shared_card_db().expect("card db");
    for (zone, grants) in [
        (Zone::Battlefield, true),
        (Zone::Hand, false),
        (Zone::Graveyard, false),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let corpse = scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
        let mut runner = scenario.build();
        place_idle(runner.state_mut(), Idle("Cryptolith Rite", zone, false), db);
        engine::game::layers::flush_layers(runner.state_mut());
        assert_eq!(
            runner.state().objects[&corpse]
                .abilities
                .iter()
                .any(is_mana_ability),
            grants,
            "Cryptolith Rite in {zone:?}"
        );
    }
}

/// Where an offer stands and for how many cycles: the combats begun, the phase, P1's life and
/// the count.
type OfferMoment = (u32, Phase, i32, u32);

/// The carried span offered on the recorded road at `state`, and its moment.
fn carried_offer(state: &GameState, case: &str) -> (NamedSpan, OfferMoment) {
    assert!(
        is_offer(state),
        "{case}: no offer, carrying {:?}",
        carried(state)
    );
    let (span, count) = offer_of(state);
    assert!(
        matches!(span.source, SpanSource::Carried(_)),
        "{case}: {span:?}"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
        "{case}"
    );
    let moment = (
        combats_begun(state),
        state.phase,
        state.players[1].life,
        fixed(&count),
    );
    (span, moment)
}

/// Old Gnawbone makes again the five Treasures a Spined Wurm's combat damage pays for.
const GNAWBONE_BOARD: AssaultBoard<'static> = AssaultBoard {
    others: &["Old Gnawbone"],
    attacker: "Spined Wurm",
    aura: None,
    mountains: 0,
    treasures: 5,
};

/// Bear Umbra on the attacking Spined Wurm untaps the five Mountains that pay.
const UMBRA_BOARD: AssaultBoard<'static> = AssaultBoard {
    others: &[],
    attacker: "Spined Wurm",
    aura: Some("Bear Umbra"),
    mountains: 5,
    treasures: 0,
};

/// `board` beside `idle`, driven from P0's precombat main until an offer stands, the turn ends or
/// a seventh combat begins.
fn assault_beside(
    board: AssaultBoard,
    pay: AssaultPay,
    idle: Option<Idle>,
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> (GameRunner, AssaultDrive) {
    let (mut runner, mut drive) = assault_board(board, Phase::PreCombatMain, pay, mode, db);
    if let Some(idle) = idle {
        place_idle(runner.state_mut(), idle, db);
    }
    assault_until(&mut runner, &mut drive, |state| {
        is_offer(state) || state.active_player != P0 || combats_begun(state) > 6
    });
    (runner, drive)
}

/// The top-level serialized fields in which a take of `cycles` from the offer at `offered`
/// differs from that many cycles driven by hand once the offer is declined.
fn assault_take_differs(
    offered: &GameState,
    drive: AssaultDrive,
    cycles: u32,
) -> std::collections::BTreeSet<String> {
    let combats = combats_begun(offered);
    let taken = taken(offered, cycles);
    let mut by_hand = GameRunner::from_state(offered.clone());
    act(&mut by_hand, GameAction::DeclineShortcut);
    by_hand.state_mut().loop_detection = LoopDetectionMode::Off;
    let mut hand_drive = AssaultDrive {
        activated_at: None,
        ..drive
    };
    assault_until(&mut by_hand, &mut hand_drive, |state| {
        combats_begun(state) == combats + cycles && assault_window(state)
    });
    crate::loop_period_remade_token_source::differing_fields(&taken, by_hand.state())
}

/// CR 733.2a: an Aggravated Assault period beside a card it never uses is offered where, and for
/// as many cycles, as the same board without the card, counted to P1's lethal crossing
/// (CR 704.5a), and an engine-paid take leaves what its cycles driven by hand leave. The cards: a
/// tapped Mana Confluence or Forgotten Monument; Kain, Traitorous Dragoon, Cecil, Dark Knight and
/// Namazu Trader, which neither attack nor enter; Carnival of Souls and Davvol, Evincar of Rath,
/// with no creature entering; Ramirez DePietro, Pillager, with no Pirate dealing damage; and an
/// instant or sorcery left in a hand or a graveyard. Time Warp held beside Mountains reaches a
/// turn (CR 500.7), since an added turn would untap them.
#[test]
fn a_period_beside_cards_it_never_uses_is_offered_as_it_is_without_them() {
    let db = shared_card_db().expect("card db");
    let untapped = |name| Idle(name, Zone::Battlefield, false);
    let tapped = |name| Idle(name, Zone::Battlefield, true);
    let in_hand = |name| Idle(name, Zone::Hand, false);
    let in_graveyard = |name| Idle(name, Zone::Graveyard, false);
    let (combat, turn) = (PeriodReach::Combat, PeriodReach::ExtraTurn);
    let groups = [
        (
            GNAWBONE_BOARD,
            AssaultPay::Engine,
            vec![
                (tapped("Mana Confluence"), combat),
                (untapped("Kain, Traitorous Dragoon"), combat),
                (untapped("Carnival of Souls"), combat),
                (untapped("Davvol, Evincar of Rath"), combat),
                (untapped("Namazu Trader"), combat),
                (tapped("Forgotten Monument"), combat),
                (in_graveyard("World at War"), combat),
                (in_hand("Jeska's Will"), combat),
                (in_hand("Time Warp"), combat),
                (untapped("Ramirez DePietro, Pillager"), combat),
            ],
        ),
        (
            GNAWBONE_BOARD,
            AssaultPay::Hand,
            vec![(tapped("Mana Confluence"), combat)],
        ),
        (
            UMBRA_BOARD,
            AssaultPay::Engine,
            vec![
                (tapped("Mana Confluence"), combat),
                (untapped("Cecil, Dark Knight"), combat),
                (untapped("Kain, Traitorous Dragoon"), combat),
                (in_graveyard("Act of Treason"), combat),
                (in_hand("Time Warp"), turn),
            ],
        ),
    ];
    let mode = LoopDetectionMode::Interactive;
    for (board, pay, beside) in &groups {
        let control = format!("{mode:?}, {pay:?}, {board:?}");
        let (runner, drive) = assault_beside(*board, *pay, None, mode, db);
        let state = runner.state();
        let (_, without @ (_, _, life, count)) = carried_offer(state, &control);
        let power = state.objects[&drive.attacker]
            .power(Reader::Outside)
            .expect("the attacker's power");
        assert_eq!(count, ((life + power - 1) / power) as u32, "{control}");
        for &(idle, reach) in beside {
            let case = format!("{control} beside {idle:?}");
            let (runner, drive) = assault_beside(*board, *pay, Some(idle), mode, db);
            let state = runner.state();
            let (span, moment) = carried_offer(state, &case);
            assert_eq!(moment, without, "{case}");
            assert_eq!(
                (span.reach, span.cause),
                (reach, NamingCause::LegalNow),
                "{case}"
            );
            assert_eq!(state.players[0].life, 20, "{case}");
            // A hand-paid take leaves other activation records than its cycles driven by hand.
            if *pay == AssaultPay::Engine {
                let differs = assault_take_differs(state, drive, 3);
                assert!(differs.is_empty(), "{case}: {differs:?}");
            }
        }
    }
}

/// CR 500.8 + CR 733.2a: Hellkite Charger wearing Bear Umbra with seven Mountains, beside World
/// at War in the graveyard, an Aggravated Assault never activated, a tapped Mana Confluence or
/// Time Warp in hand, is offered where, and for as many cycles, as without the card, counted to
/// P1's lethal crossing (CR 704.5a), and a take leaves what its cycles driven by hand leave.
#[test]
fn a_hellkite_charger_period_beside_cards_it_never_uses_is_offered_as_it_is_without_them() {
    let db = shared_card_db().expect("card db");
    let offered = |idle: Option<Idle>, mode| {
        let (mut runner, charger) = charger_board(7, true, &[], mode, db);
        if let Some(idle) = idle {
            place_idle(runner.state_mut(), idle, db);
        }
        charger_until(
            &mut runner,
            charger,
            |_| true,
            |state| is_offer(state) || state.active_player != P0 || combats_begun(state) > 6,
        );
        (runner, charger)
    };
    let mode = LoopDetectionMode::Interactive;
    let control = format!("{mode:?}");
    let (runner, charger) = offered(None, mode);
    let state = runner.state();
    let (_, without @ (_, _, life, count)) = carried_offer(state, &control);
    let power = state.objects[&charger]
        .power(Reader::Outside)
        .expect("the Charger's power");
    assert_eq!(count, ((life + power - 1) / power) as u32, "{control}");
    for idle in [
        Idle("World at War", Zone::Graveyard, false),
        Idle("Aggravated Assault", Zone::Battlefield, false),
        Idle("Mana Confluence", Zone::Battlefield, true),
        Idle("Time Warp", Zone::Hand, false),
    ] {
        let case = format!("{mode:?} beside {idle:?}");
        let (runner, charger) = offered(Some(idle), mode);
        let state = runner.state();
        let (span, moment) = carried_offer(state, &case);
        assert_eq!(moment, without, "{case}");
        assert_eq!(
            (span.reach, span.cause),
            (PeriodReach::Combat, NamingCause::TriggerTop),
            "{case}"
        );
        assert_eq!(state.players[0].life, 20, "{case}");

        let combats = combats_begun(state);
        let taken = taken(state, 3);
        let mut by_hand = GameRunner::from_state(state.clone());
        act(&mut by_hand, GameAction::DeclineShortcut);
        by_hand.state_mut().loop_detection = LoopDetectionMode::Off;
        charger_until(
            &mut by_hand,
            charger,
            |_| true,
            |state| combats_begun(state) == combats + 3 && charger_trigger_top(state),
        );
        let differs =
            crate::loop_period_remade_token_source::differing_fields(&taken, by_hand.state());
        assert!(differs.is_empty(), "{case}: {differs:?}");
    }
}

/// CR 119.4 + CR 119.3 + CR 733.2a: Aggravated Assault paid by four Mountains and Mana Confluence
/// ("{T}, Pay 1 life: Add one mana of any color.") beside Sinister Monolith ("At the beginning of
/// combat on your turn, each opponent loses 1 life and you gain 1 life."): each cycle P0 pays 1
/// life and gains 1, and P1 loses the attacker's combat damage and 1 more. The period is offered
/// at its second combat, counted to P1's lethal crossing (CR 704.5a), and a take leaves what its
/// cycles driven by hand leave.
#[test]
fn a_period_paying_life_its_own_trigger_regains_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    let board = AssaultBoard {
        others: &["Mana Confluence", "Sinister Monolith"],
        attacker: "Spined Wurm",
        aura: Some("Bear Umbra"),
        mountains: 4,
        treasures: 0,
    };
    let mode = LoopDetectionMode::Interactive;
    let case = format!("{mode:?}");
    let (runner, drive) = assault_beside(board, AssaultPay::Engine, None, mode, db);
    let state = runner.state();
    let (span, (combats, phase, life, count)) = carried_offer(state, &case);
    assert_eq!(
        (combats, phase, span.reach, span.cause),
        (
            2,
            Phase::PostCombatMain,
            PeriodReach::Combat,
            NamingCause::LegalNow
        ),
        "{case}"
    );
    assert_eq!(state.players[0].life, 20, "{case}");
    let lost_each_cycle = state.objects[&drive.attacker]
        .power(Reader::Outside)
        .expect("the attacker's power")
        + 1;
    assert_eq!(
        count,
        ((life + lost_each_cycle - 1) / lost_each_cycle) as u32,
        "{case}"
    );
    let differs = assault_take_differs(state, drive, 3);
    assert!(differs.is_empty(), "{case}: {differs:?}");
}

/// CR 505.1a + CR 733.2a: Neheb, the Eternal ("At the beginning of each of your postcombat main
/// phases, add {R} for each 1 life your opponents have lost this turn.") attacking beside five
/// Mountains, with Aggravated Assault first activated in the first postcombat main, is offered at
/// the second combat's postcombat main, counted to P1's lethal crossing (CR 704.5a), with or
/// without a Hill Giant that stays home, and a take leaves what its cycles driven by hand leave.
#[test]
fn an_aggravated_assault_period_paid_by_neheb_and_lands_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    for others in [&[][..], &["Hill Giant"][..]] {
        let board = AssaultBoard {
            others,
            attacker: "Neheb, the Eternal",
            aura: None,
            mountains: 5,
            treasures: 0,
        };
        let mode = LoopDetectionMode::Interactive;
        let case = format!("{others:?}, {mode:?}");
        let (mut runner, mut drive) =
            assault_board(board, Phase::PreCombatMain, AssaultPay::Engine, mode, db);
        // The precombat main passes without an activation.
        drive.activated_at = Some(0);
        assault_until(&mut runner, &mut drive, |state| {
            is_offer(state) || state.active_player != P0 || combats_begun(state) > 6
        });
        let state = runner.state();
        let (span, (combats, phase, life, count)) = carried_offer(state, &case);
        assert_eq!(
            (combats, phase, span.reach, span.cause),
            (
                2,
                Phase::PostCombatMain,
                PeriodReach::Combat,
                NamingCause::LegalNow
            ),
            "{case}"
        );
        let power = state.objects[&drive.attacker]
            .power(Reader::Outside)
            .expect("Neheb's power");
        assert_eq!(count, ((life + power - 1) / power) as u32, "{case}");
        let differs = assault_take_differs(state, drive, 2);
        assert!(differs.is_empty(), "{case}: {differs:?}");
    }
}

/// Whether an object of P0's outside its library has a mana ability: one it functions with, one
/// it is printed with, or one a static it is printed with grants.
fn mana_ability_outside_library(state: &GameState) -> bool {
    state.objects.values().any(|object| {
        (object.owner == P0 || object.controller == P0)
            && object.zone != Zone::Library
            && (object.abilities.iter().any(is_mana_ability)
                || object.base_abilities.iter().any(is_mana_ability)
                || object
                    .base_static_definitions
                    .iter()
                    .flat_map(|statik| &statik.modifications)
                    .any(|modification| {
                        matches!(
                            modification,
                            ContinuousModification::GrantAbility { definition }
                                if is_mana_ability(definition)
                        )
                    }))
    })
}

/// CR 505.1a + CR 500.8 + CR 733.2a: Aggravated Assault paid by Neheb, the Eternal alone ("At the
/// beginning of each of your postcombat main phases, add {R} for each 1 life your opponents have
/// lost this turn."), the main phase it adds being a postcombat main phase. A Spined Wurm attacks
/// beside Neheb, or Neheb attacks and one Treasure pays the fifth mana of the first activation;
/// at the offer nothing of P0's outside its library has a mana ability. The period is offered at
/// the second combat's postcombat main, counted to P1's lethal crossing (CR 704.5a); a take
/// leaves what its cycles driven by hand leave, and the whole count ends the game. A mana ability
/// held anywhere there would be seen: a Mountain's or Llanowar Elves' ("{T}: Add {G}."), also
/// under Frogify ("Enchanted creature loses all abilities …"); the one Cryptolith Rite grants
/// ("Creatures you control have "{T}: Add one mana of any color.""); and the one Urborg, Tomb of
/// Yawgmoth has on the battlefield for being a Swamp (CR 305.6).
#[test]
fn an_aggravated_assault_period_paid_by_neheb_alone_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    let boards = [
        AssaultBoard {
            others: &["Neheb, the Eternal"],
            attacker: "Spined Wurm",
            aura: None,
            mountains: 0,
            treasures: 0,
        },
        AssaultBoard {
            others: &[],
            attacker: "Neheb, the Eternal",
            aura: None,
            mountains: 0,
            treasures: 1,
        },
    ];
    for board in boards {
        let mode = LoopDetectionMode::Interactive;
        for pay in [AssaultPay::Engine, AssaultPay::Hand] {
            let case = format!("{board:?}, {mode:?}, {pay:?}");
            let (mut runner, mut drive) = assault_board(board, Phase::PreCombatMain, pay, mode, db);
            assault_until(&mut runner, &mut drive, |state| {
                is_offer(state) || state.active_player != P0 || combats_begun(state) > 6
            });
            let state = runner.state();
            let (span, (combats, phase, life, count)) = carried_offer(state, &case);
            assert_eq!(
                (combats, phase, span.reach, span.cause),
                (
                    2,
                    Phase::PostCombatMain,
                    PeriodReach::Combat,
                    NamingCause::LegalNow
                ),
                "{case}"
            );
            assert!(!mana_ability_outside_library(state), "{case}");
            let power = state.objects[&drive.attacker]
                .power(Reader::Outside)
                .expect("a power");
            assert_eq!(count, ((life + power - 1) / power) as u32, "{case}");
            let differs = assault_take_differs(state, drive, 3);
            assert!(differs.is_empty(), "{case}: {differs:?}");

            let events = take(&mut runner, count);
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::GameOver { winner: Some(P0) },
                "{case}"
            );
            assert!(
                events.contains(&GameEvent::GameOver { winner: Some(P0) }),
                "{case}"
            );
        }
    }
    for (name, zones) in [
        ("Mountain", &[Zone::Hand][..]),
        (
            "Llanowar Elves",
            &[Zone::Hand, Zone::Graveyard, Zone::Exile][..],
        ),
        (
            "Cryptolith Rite",
            &[Zone::Battlefield, Zone::Hand, Zone::Graveyard][..],
        ),
        (RETRACE_LAND, &[Zone::Battlefield][..]),
    ] {
        for zone in zones {
            let idle = Some(Idle(name, *zone, false));
            let mode = LoopDetectionMode::Interactive;
            let (runner, _) = assault_beside(boards[0], AssaultPay::Engine, idle, mode, db);
            assert!(
                mana_ability_outside_library(runner.state()),
                "{name} in {zone:?}"
            );
        }
    }
    let (mut runner, mut drive) = assault_board(
        boards[0],
        Phase::PreCombatMain,
        AssaultPay::Engine,
        LoopDetectionMode::Interactive,
        db,
    );
    let state = runner.state_mut();
    place_idle(state, Idle("Llanowar Elves", Zone::Battlefield, false), db);
    let elves = in_zone(state, &state.battlefield, "Llanowar Elves").expect("placed");
    let frogify = place(state, P0, "Frogify", db);
    attach_to(state, frogify, elves);
    assault_until(&mut runner, &mut drive, |state| {
        is_offer(state) || state.active_player != P0 || combats_begun(state) > 6
    });
    let state = runner.state();
    assert!(
        !state.objects[&elves].abilities.iter().any(is_mana_ability),
        "reach: Frogify takes the Elves' ability"
    );
    assert!(mana_ability_outside_library(state), "Elves under Frogify");
}

/// The land a retraced Waves of Aggression discards. It has no printed mana ability and only
/// moves between hand and graveyard, so it never has the one a land on the battlefield has for
/// the Swamp type it gives (CR 305.6).
const RETRACE_LAND: &str = "Urborg, Tomb of Yawgmoth";

/// One action of a retraced Waves of Aggression period: cast it from P0's graveyard once per
/// main phase when the land is in hand and the pool holds its five mana, discard the land for it,
/// attack P1 with `attacker` whenever it is untapped, and pass every other priority.
fn waves_step(runner: &mut GameRunner, attacker: ObjectId, cast_at: &mut Option<u32>) {
    let state = runner.state();
    let action = match &state.waiting_for {
        WaitingFor::Priority { .. } if assault_window(state) => {
            let combats = combats_begun(state);
            let waves = in_zone(state, &state.players[0].graveyard, "Waves of Aggression");
            let land = in_zone(state, &state.players[0].hand, RETRACE_LAND);
            match (waves, land) {
                (Some(waves), Some(_))
                    if *cast_at != Some(combats)
                        && state.players[0].mana_pool.total() >= ASSAULT_COST =>
                {
                    *cast_at = Some(combats);
                    GameAction::CastSpell {
                        object_id: waves,
                        card_id: state.objects[&waves].card_id,
                        targets: vec![],
                        payment_mode: CastPaymentMode::Auto,
                    }
                }
                _ => GameAction::PassPriority,
            }
        }
        WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
        WaitingFor::PayCost { choices, .. } => GameAction::SelectCards {
            cards: choices.clone(),
        },
        WaitingFor::DeclareAttackers { player, .. }
            if *player == P0 && !state.objects[&attacker].tapped =>
        {
            GameAction::DeclareAttackers {
                attacks: vec![(attacker, AttackTarget::Player(P1))],
                bands: vec![],
            }
        }
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        other => panic!("the Waves drive has no answer to {other:?}"),
    };
    act(runner, action);
}

/// CR 505.1a + CR 500.8 + CR 702.81a + CR 733.2a: Waves of Aggression ("Untap all creatures that
/// attacked this turn. After this main phase, there is an additional combat phase followed by an
/// additional main phase. Retrace") cast from the graveyard each postcombat main with the mana
/// Neheb, the Eternal adds there, discarding the land Kirri, Talented Sprout ("At the beginning of
/// each of your postcombat main phases, return target Plant, Treefolk, or land card from your
/// graveyard to your hand.") returns there, while a Spined Wurm attacks. Nothing of P0's outside
/// its library taps for mana. The period is offered at the second combat's postcombat main,
/// counted to P1's lethal crossing (CR 704.5a); a take leaves what its cycles driven by hand
/// leave, and the whole count ends the game. Without Kirri the land stays in the graveyard and
/// nothing is offered.
#[test]
fn a_retraced_waves_of_aggression_period_paid_by_neheb_is_offered_and_taken() {
    let db = shared_card_db().expect("card db");
    let boards = [
        (&["Kirri, Talented Sprout", "Neheb, the Eternal"][..], true),
        (&["Neheb, the Eternal"][..], false),
    ];
    for (others, recurs) in boards {
        let mode = LoopDetectionMode::Interactive;
        let case = format!("{others:?}, {mode:?}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 200);
        scenario.with_library_top(P0, &["Island"; 25]);
        scenario.with_library_top(P1, &["Island"; 25]);
        let mut permanents: Vec<ObjectId> = others
            .iter()
            .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
            .collect();
        let attacker = scenario.add_real_card(P0, "Spined Wurm", Zone::Battlefield, db);
        permanents.push(attacker);
        scenario.add_real_card(P0, "Waves of Aggression", Zone::Graveyard, db);
        scenario.add_real_card(P0, RETRACE_LAND, Zone::Hand, db);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let before = state.turn_number.saturating_sub(1);
        for id in permanents {
            let object = state.objects.get_mut(&id).expect("placed");
            object.entered_battlefield_turn = Some(before);
            object.summoning_sick = false;
        }
        state.loop_detection = mode;
        let mut cast_at = None;
        let mut casts = 0;
        for _ in 0..4000 {
            let state = runner.state();
            if is_offer(state) || state.active_player != P0 || combats_begun(state) > 6 {
                break;
            }
            let before = cast_at;
            waves_step(&mut runner, attacker, &mut cast_at);
            casts += u32::from(cast_at != before);
        }
        let state = runner.state().clone();
        assert!(!mana_ability_outside_library(&state), "{case}");
        if !recurs {
            assert!(!is_offer(&state), "{case}");
            assert_eq!(casts, 1, "reach: {case} casts Waves of Aggression once");
            continue;
        }
        let (span, (combats, phase, life, count)) = carried_offer(&state, &case);
        assert_eq!(
            (combats, phase, span.reach, span.cause),
            (
                2,
                Phase::PostCombatMain,
                PeriodReach::Combat,
                NamingCause::LegalNow
            ),
            "{case}"
        );
        let power = state.objects[&attacker]
            .power(Reader::Outside)
            .expect("a power");
        assert_eq!(count, ((life + power - 1) / power) as u32, "{case}");

        let taken = taken(&state, 3);
        let mut by_hand = GameRunner::from_state(state.clone());
        act(&mut by_hand, GameAction::DeclineShortcut);
        by_hand.state_mut().loop_detection = LoopDetectionMode::Off;
        let mut hand_cast_at = None;
        for _ in 0..4000 {
            let state = by_hand.state();
            if combats_begun(state) == combats + 3
                && assault_window(state)
                && in_zone(state, &state.players[0].hand, RETRACE_LAND).is_some()
            {
                break;
            }
            waves_step(&mut by_hand, attacker, &mut hand_cast_at);
        }
        let differs =
            crate::loop_period_remade_token_source::differing_fields(&taken, by_hand.state());
        assert!(differs.is_empty(), "{case}: {differs:?}");

        let events = take(&mut runner, count);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(P0) },
            "{case}"
        );
        assert!(
            events.contains(&GameEvent::GameOver { winner: Some(P0) }),
            "{case}"
        );
    }
}

/// Aggravated Assault, an attacking Spined Wurm and `others` on P0's battlefield with no land,
/// each Frontier Siege there with Khans chosen as it entered.
fn siege_board(
    others: &[&str],
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> (GameRunner, AssaultDrive) {
    let board = AssaultBoard {
        others,
        attacker: "Spined Wurm",
        aura: None,
        mountains: 0,
        treasures: 0,
    };
    let (mut runner, drive) =
        assault_board(board, Phase::PreCombatMain, AssaultPay::Hand, mode, db);
    for (_, object) in runner.state_mut().objects.iter_mut() {
        if object.name == "Frontier Siege" {
            object
                .chosen_attributes
                .push(ChosenAttribute::Label("Khans".to_string()));
        }
    }
    (runner, drive)
}

/// What an Aggravated Assault drive through P0's turn carried: the confirmer's verdicts on the
/// carried spans, and each carried key's face and reach.
type Carrying = (
    Vec<Result<Vec<String>, OfferRefusal>>,
    Vec<(Option<String>, PeriodReach)>,
);

/// Drives `drive` through P0's turn, which makes no offer.
fn carried_through_turn(runner: &mut GameRunner, drive: &mut AssaultDrive, case: &str) -> Carrying {
    let (mut verdicts, mut gathered_at, mut faces) = (Vec::new(), 0, Vec::new());
    for _ in 0..4000 {
        let state = runner.state();
        assert!(!is_offer(state), "{case}");
        if state.active_player != P0 || combats_begun(state) > 8 {
            break;
        }
        gather_carried_verdicts(state, &mut gathered_at, &mut verdicts);
        for span in carried(state) {
            let key = (span.face, span.reach);
            if !faces.contains(&key) {
                faces.push(key);
            }
        }
        assault_step(runner, drive);
    }
    assert_eq!(runner.state().active_player, P1, "{case}");
    verdicts.dedup();
    (verdicts, faces)
}

/// CR 505.1a + CR 500.8: what an added main phase does not feed is not carried, and what it
/// feeds is. Glóin the Mighty ("At the beginning of your first main phase, add {R}{R}.") beside
/// Aggravated Assault pays one activation with three Treasures, whoever taps them, and adds
/// nothing in the main phase that activation adds; the combat phase Najeela, the Blade-Blossom
/// would add ("{W}{U}{B}{R}{G}: … After this phase, there is an additional combat phase. Activate
/// only during combat.") brings no main phase for Neheb, the Eternal, while a Hill Giant attacks.
/// Neheb attacking alone beside Aggravated Assault adds four mana for its five: its trigger is
/// carried as far as a combat and the period never comes round; with Time Warp ("Target player
/// takes an extra turn after this one.") in hand it is carried as far as a turn (CR 500.7).
/// Frontier Siege with Khans chosen ("At the beginning of each of your main phases, add {G}{G}.")
/// beside Aggravated Assault adds two mana for its five: its trigger is carried as far as a
/// combat.
#[test]
fn a_trigger_an_added_main_phase_does_not_feed_is_not_carried() {
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    let board = AssaultBoard {
        others: &["Glóin the Mighty"],
        attacker: "Spined Wurm",
        aura: None,
        mountains: 0,
        treasures: 3,
    };
    for pay in [AssaultPay::Engine, AssaultPay::Hand] {
        let case = format!("Glóin, {mode:?}, {pay:?}");
        let (mut runner, mut drive) = assault_board(board, Phase::Upkeep, pay, mode, db);
        let (verdicts, faces) = carried_through_turn(&mut runner, &mut drive, &case);
        assert_eq!(
            drive.activations, 1,
            "reach: {case}: Glóin's mana pays once"
        );
        assert_eq!(runner.state().players[1].life, 195, "reach: {case}");
        assert_eq!((verdicts, faces), (vec![], vec![]), "{case}");
    }

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 25]);
    scenario.with_library_top(P1, &["Island"; 25]);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    for name in [
        "Najeela, the Blade-Blossom",
        "Neheb, the Eternal",
        "Hill Giant",
    ] {
        place_idle(state, Idle(name, Zone::Battlefield, false), db);
    }
    state.loop_detection = mode;
    let on_battlefield = |name| in_zone(state, &state.battlefield, name).expect("placed");
    // Najeela's ability is never activated: Neheb adds three mana, and no Warrior attacks.
    let mut drive = AssaultDrive {
        assault: on_battlefield("Najeela, the Blade-Blossom"),
        attacker: on_battlefield("Hill Giant"),
        pay: AssaultPay::Engine,
        activated_at: None,
        activations: 0,
    };
    let (verdicts, faces) = carried_through_turn(&mut runner, &mut drive, "Najeela");
    assert_eq!(drive.activations, 0, "{mode:?}");
    assert_eq!(
        runner.state().players[1].life,
        17,
        "reach: {mode:?}: Neheb's trigger had three mana to add"
    );
    assert_eq!((verdicts, faces), (vec![], vec![]), "{mode:?}");

    let board = AssaultBoard {
        others: &[],
        attacker: "Neheb, the Eternal",
        aura: None,
        mountains: 0,
        treasures: 0,
    };
    for (held, reach) in [
        (None, PeriodReach::Combat),
        (Some("Time Warp"), PeriodReach::ExtraTurn),
    ] {
        let (mut runner, mut drive) =
            assault_board(board, Phase::PreCombatMain, AssaultPay::Engine, mode, db);
        if let Some(held) = held {
            place_idle(runner.state_mut(), Idle(held, Zone::Hand, false), db);
        }
        let (verdicts, faces) = carried_through_turn(&mut runner, &mut drive, "Neheb alone");
        assert_eq!(drive.activations, 0, "{mode:?}");
        assert_eq!(
            (verdicts, faces),
            (
                vec![],
                vec![(Some("Neheb, the Eternal".to_string()), reach)]
            ),
            "{held:?}, {mode:?}"
        );
    }

    let (mut runner, mut drive) = siege_board(&["Frontier Siege"], mode, db);
    let (verdicts, faces) = carried_through_turn(&mut runner, &mut drive, "Frontier Siege");
    assert_eq!(drive.activations, 0, "{mode:?}");
    assert_eq!(runner.state().players[1].life, 195, "reach: {mode:?}");
    assert_eq!(
        (verdicts, faces),
        (
            vec![],
            vec![(Some("Frontier Siege".to_string()), PeriodReach::Combat)]
        ),
        "{mode:?}"
    );
}

/// CR 505.1a + CR 733.2a: an added main phase whose trigger pays too little is carried and
/// refused by the confirmer's replay, which cannot pay for Aggravated Assault a third time from
/// ten Treasures, whoever taps them. Belbe, Corrupted Observer ("At the beginning of each
/// postcombat main phase, the active player adds {C}{C} for each of your opponents who lost life
/// this turn.") adds two colorless mana for a Spined Wurm's attack; Neheb, the Eternal adds none
/// while an Ornithopter attacks.
#[test]
fn an_added_main_phase_that_pays_too_little_is_carried_and_refused() {
    let db = shared_card_db().expect("card db");
    let boards = [
        ("Belbe, Corrupted Observer", "Spined Wurm", 190),
        ("Neheb, the Eternal", "Ornithopter", 200),
    ];
    for (payer, attacker, life) in boards {
        let mode = LoopDetectionMode::Interactive;
        for pay in [AssaultPay::Engine, AssaultPay::Hand] {
            let case = format!("{payer}, {mode:?}, {pay:?}");
            let board = AssaultBoard {
                others: &[payer],
                attacker,
                aura: None,
                mountains: 0,
                treasures: 10,
            };
            let (mut runner, mut drive) = assault_board(board, Phase::PreCombatMain, pay, mode, db);
            let (verdicts, faces) = carried_through_turn(&mut runner, &mut drive, &case);
            assert_eq!(drive.activations, 2, "reach: {case}");
            assert_eq!(runner.state().players[1].life, life, "reach: {case}");
            assert!(
                faces.contains(&(Some(payer.to_string()), PeriodReach::Combat)),
                "{case}: {faces:?}"
            );
            assert_eq!(
                verdicts,
                vec![Err(OfferRefusal::IllegalReplayedPlay)],
                "{case}"
            );
        }
    }
}
use crate::loop_period_remade_token_source::differing_fields;
use std::collections::{BTreeMap, BTreeSet};

type HandStep = dyn FnMut(&mut GameRunner) -> Result<(), EngineError>;

/// A board played by hand one action at a time: its runner, the action, the frame a period ends
/// on, and the periods made so far.
struct HandBoard {
    runner: GameRunner,
    /// `Err` is the reducer refusing the board's next action.
    step: Box<HandStep>,
    window: fn(&GameState) -> bool,
    periods: Box<dyn Fn(&GameState) -> u32>,
}

/// Case name, board, P1's permanents, (P0, P1) life, (count, suggested), where the hand game stops.
type AssaultRow = (
    &'static str,
    AssaultBoard<'static>,
    &'static [&'static str],
    (i32, i32),
    (u32, u32),
    HandStop,
);
/// Case name, card, lands, (P0, P1) life, the ability picked, (count, suggested), where the hand game stops.
type InStepRow = (
    &'static str,
    &'static str,
    &'static [(&'static str, usize)],
    (i32, i32),
    fn(&GameState, ObjectId) -> usize,
    (u32, u32),
    HandStop,
);
type MakeHand = Box<dyn Fn(LoopDetectionMode) -> HandBoard>;

/// What stops the hand game a counted offer is measured against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandStop {
    /// The period's resource runs out with the game still on.
    Spent,
    /// The last period the offer counts ends the game (CR 104.3b, CR 704.5a).
    GameEnds,
}

fn game_over(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::GameOver { .. })
}

/// CR 733.2a + CR 118.3: drives `make` in each mode to its first offer and asserts that the offer
/// states `count` repetitions and suggests `suggested`; that it performed nothing, and declining
/// it leaves what the same actions leave with detection off, on the whole serialized state; that
/// from the declined frame the hand game makes `count` periods, stopping as `stop` says; that a
/// take of one, of half, of one fewer and of the whole count each leaves what that many hand
/// periods leave; and that a declaration of one more performs nothing. Returns each mode's offer.
fn assert_counted_offer(
    case: &str,
    make: &dyn Fn(LoopDetectionMode) -> HandBoard,
    (count, suggested): (u32, u32),
    stop: HandStop,
) -> Vec<GameState> {
    let mut offers = Vec::new();
    let mode = LoopDetectionMode::Interactive;
    let case = format!("{case}, {mode:?}");
    let mut board = make(mode);
    let mut actions = 0;
    while !is_offer(board.runner.state()) {
        let state = board.runner.state();
        assert!(
            actions < 2000 && state.active_player == P0 && !game_over(state),
            "{case}: not offered"
        );
        (board.step)(&mut board.runner).expect("the board's next action");
        actions += 1;
    }
    let offered = board.runner.state().clone();
    let WaitingFor::LoopShortcut { schema, .. } = &offered.waiting_for else {
        unreachable!("is_offer")
    };
    assert_eq!(
        (schema.deliverable_capacity, fixed(&schema.iteration_count)),
        (count, suggested),
        "{case}"
    );

    let mut undetected = make(LoopDetectionMode::Off);
    for _ in 0..actions {
        (undetected.step)(&mut undetected.runner).expect("the board's next action");
    }
    assert_eq!(
        differing_fields(&offered, undetected.runner.state()),
        BTreeSet::from(["waiting_for".to_string()]),
        "{case}: the offer performed nothing"
    );
    let mut hand = GameRunner::from_state(offered.clone());
    act(&mut hand, GameAction::DeclineShortcut);
    let declined = hand.state().clone();
    assert!(
        differing_fields(&declined, undetected.runner.state()).is_empty(),
        "{case}: declining leaves the hand-played state"
    );

    hand.state_mut().loop_detection = LoopDetectionMode::Off;
    let start = (board.periods)(&offered);
    let mut frames: Vec<GameState> = Vec::new();
    let mut ended = false;
    for _ in 0..6000 {
        let state = hand.state();
        if game_over(state) {
            ended = true;
            break;
        }
        if state.active_player != P0 || frames.len() as u32 > count {
            break;
        }
        if (board.window)(state) && (board.periods)(state) == start + frames.len() as u32 + 1 {
            frames.push(state.clone());
        }
        // The hand game ends where the reducer refuses its next play.
        let mut trial = GameRunner::from_state(state.clone());
        if (board.step)(&mut trial).is_err() {
            break;
        }
        hand = trial;
    }
    let made = frames.len() as u32 + u32::from(ended);
    assert_eq!(
        (made, ended),
        (count, stop == HandStop::GameEnds),
        "{case}: the hand count"
    );

    let mut takes = vec![1, count / 2, count - 1, count];
    takes.retain(|k| *k >= 1);
    takes.dedup();
    for k in takes {
        let reference = frames.get(k as usize - 1).unwrap_or(hand.state());
        let differs = differing_fields(&taken(&offered, k), reference);
        assert!(
            differs.is_empty(),
            "{case}: a take of {k} differs in {differs:?}"
        );
    }
    let mut over = GameRunner::from_state(offered.clone());
    act(
        &mut over,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count + 1),
            template: None,
        },
    );
    let mut declined_off = declined.clone();
    declined_off.loop_detection = LoopDetectionMode::Off;
    assert!(
        differing_fields(over.state(), &declined_off).is_empty(),
        "{case}: a declaration of {} performed something",
        count + 1
    );
    offers.push(offered);
    offers
}

/// The Aggravated Assault board with `lives` (0 keeps the board's), engine-paid; a period is an
/// activation and the combat it adds.
fn assault_hand(
    board: AssaultBoard<'static>,
    lives: (i32, i32),
) -> impl Fn(LoopDetectionMode) -> HandBoard {
    move |mode| {
        let db = shared_card_db().expect("card db");
        let (mut runner, mut drive) =
            assault_board(board, Phase::PreCombatMain, AssaultPay::Engine, mode, db);
        for (seat, life) in [(0, lives.0), (1, lives.1)] {
            if life > 0 {
                runner.state_mut().players[seat].life = life;
            }
        }
        let first = std::rc::Rc::new(std::cell::Cell::new((0u32, None::<u32>)));
        let seen = first.clone();
        HandBoard {
            runner,
            step: Box::new(move |runner| {
                let combats = combats_begun(runner.state());
                let action = assault_action(runner.state(), &mut drive);
                runner.act(action)?;
                let at = first.get().1.or((drive.activations > 0).then_some(combats));
                first.set((drive.activations, at));
                Ok(())
            }),
            window: assault_window,
            periods: Box::new(move |state| {
                let (made, first) = seen.get();
                combats_begun(state)
                    .saturating_sub(first.unwrap_or(0))
                    .min(made)
            }),
        }
    }
}

/// The Hellkite Charger board; a period is a combat.
fn charger_hand(
    mountains: usize,
    umbra: bool,
    others: &'static [&'static str],
) -> impl Fn(LoopDetectionMode) -> HandBoard {
    move |mode| {
        let db = shared_card_db().expect("card db");
        let (runner, charger) = charger_board(mountains, umbra, others, mode, db);
        HandBoard {
            runner,
            step: Box::new(move |runner| {
                let action = charger_action(runner.state(), charger, true);
                runner.act(action).map(drop)
            }),
            window: |state| {
                matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
                    && charger_trigger_top(state)
            },
            periods: Box::new(combats_begun),
        }
    }
}

/// P0 in their first main phase with `card` carrying `counters` +1/+1 counters and `lands`, at
/// `lives`; a period is one activation of `card`'s ability `pick` chooses, aimed at P1.
fn in_step_hand(
    card: &'static str,
    counters: u32,
    lands: &'static [(&'static str, usize)],
    lives: (i32, i32),
    pick: fn(&GameState, ObjectId) -> usize,
) -> impl Fn(LoopDetectionMode) -> HandBoard {
    move |mode| {
        let db = shared_card_db().expect("card db");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, lives.0);
        scenario.with_life(P1, lives.1);
        scenario.with_library_top(P0, &["Island"; 25]);
        scenario.with_library_top(P1, &["Island"; 25]);
        let source = scenario.add_real_card(P0, card, Zone::Battlefield, db);
        if counters > 0 {
            scenario.with_counter(source, CounterType::Plus1Plus1, counters);
        }
        for (land, n) in lands {
            for _ in 0..*n {
                scenario.add_real_card(P0, land, Zone::Battlefield, db);
            }
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = mode;
        let index = pick(runner.state(), source);
        let made = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let seen = made.clone();
        HandBoard {
            runner,
            step: Box::new(move |runner| {
                in_step_activation(runner, source, index, &made);
                Ok(())
            }),
            window: |state| {
                matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
                    && state.stack.is_empty()
            },
            periods: Box::new(move |_| seen.get()),
        }
    }
}

/// One action of an in-step board: `source`'s ability `index` activated when legal and settled
/// with P1 named at every target prompt, or the step's pass when it is not.
fn in_step_activation(
    runner: &mut GameRunner,
    source: ObjectId,
    index: usize,
    made: &std::cell::Cell<u32>,
) {
    let mut trial = GameRunner::from_state(runner.state().clone());
    let activation = GameAction::ActivateAbility {
        source_id: source,
        ability_index: index,
        payment_mode: CastPaymentMode::Auto,
    };
    if trial.act(activation).is_err() {
        let pass = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        act(runner, pass);
        return;
    }
    *runner = trial;
    made.set(made.get() + 1);
    for _ in 0..40 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::LoopShortcut { .. } | WaitingFor::GameOver { .. } => return,
            WaitingFor::Priority { player } if *player == P0 && state.stack.is_empty() => return,
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            _ => GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            },
        };
        act(runner, action);
    }
    panic!("the activation did not settle");
}

fn ping_ability(state: &GameState, id: ObjectId) -> usize {
    state.objects[&id]
        .abilities
        .iter()
        .position(|a| matches!(*a.effect, Effect::DealDamage { .. }))
        .expect("the ping")
}

fn mana_ability(state: &GameState, id: ObjectId) -> usize {
    ability(state, id, true)
}

fn other_ability(state: &GameState, id: ObjectId) -> usize {
    ability(state, id, false)
}

const UMBRA_FOUR: AssaultBoard<'static> = AssaultBoard {
    others: &[],
    attacker: "Spined Wurm",
    aura: Some("Bear Umbra"),
    mountains: 4,
    treasures: 0,
};

const fn on_treasures(
    others: &'static [&'static str],
    attacker: &'static str,
) -> AssaultBoard<'static> {
    AssaultBoard {
        others,
        attacker,
        aura: None,
        mountains: 0,
        treasures: 20,
    }
}

/// CR 733.2a + CR 118.3 + CR 701.21a + CR 701.26a: Aggravated Assault ("{3}{R}{R}: Untap all
/// creatures you control. After this main phase, there is an additional combat phase followed by
/// an additional main phase.") paid by Treasures ("{T}, Sacrifice this token: Add one mana of any
/// color.") or Mountains that nothing replaces in kind. Grim Hireling ("Whenever one or more
/// creatures you control deal combat damage to a player, create two Treasure tokens.") and Old
/// Gnawbone ("Whenever a creature you control deals combat damage to a player, create that many
/// Treasure tokens.") behind Grizzly Bears make two of the five spent; behind Ornithopter, and
/// beside Virtue of Courage or Smaug the Impenetrable, combat makes none; Bear Umbra untaps four
/// Mountains and a Treasure pays the fifth. Each is offered at the periods its Treasures or lands
/// pay for from the offer frame.
#[test]
fn a_period_spending_its_controllers_treasures_or_lands_is_offered_at_its_hand_count() {
    let boards = [
        (on_treasures(&["Grim Hireling"], "Spined Wurm"), 4),
        (on_treasures(&["Old Gnawbone"], "Grizzly Bears"), 4),
        (on_treasures(&["Old Gnawbone"], "Ornithopter"), 2),
        (on_treasures(&["Virtue of Courage"], "Spined Wurm"), 2),
        (on_treasures(&["Smaug the Impenetrable"], "Spined Wurm"), 2),
        (on_treasures(&[], "Spined Wurm"), 2),
        (
            AssaultBoard {
                treasures: 6,
                ..UMBRA_FOUR
            },
            4,
        ),
        (
            AssaultBoard {
                mountains: 20,
                aura: None,
                ..UMBRA_FOUR
            },
            2,
        ),
    ];
    for (board, count) in boards {
        let case = format!("{board:?}");
        assert_counted_offer(
            &case,
            &assault_hand(board, (0, 0)),
            (count, count),
            HandStop::Spent,
        );
    }
}

/// CR 704.5a + CR 733.2a: Bear Umbra and six Treasures with P1 at 22 life, where P1's life binds
/// before the Treasures, and at 43, where the Treasures bind first: the offer is what the hand
/// game performs in each order, the repetition that ends the game counted.
#[test]
fn a_spend_and_a_seat_threshold_offer_whichever_binds_first() {
    let six = AssaultBoard {
        treasures: 6,
        ..UMBRA_FOUR
    };
    assert_counted_offer(
        "P1 at 22",
        &assault_hand(six, (0, 22)),
        (2, 2),
        HandStop::GameEnds,
    );
    assert_counted_offer(
        "P1 at 43",
        &assault_hand(six, (0, 43)),
        (4, 4),
        HandStop::Spent,
    );
}

/// CR 118.3 + CR 119.4 + CR 733.2a: a period paying its controller's life is counted by the
/// repetitions it can pay for. Mana Confluence ("{T}, Pay 1 life: Add one mana of any color.")
/// pays the fifth mana of Bear Umbra's four Mountains, also with three Treasures beside it, and
/// with Energy Field ("Prevent all damage that would be dealt to you by sources you don't
/// control.") under P1, where nothing moves but P0's life; Hall of the Bandit Lord ("{T}, Pay 3
/// life: Add {C}.") from 17 life pays only while 3 life is left; Treasonous Ogre's "Pay 3 life:
/// Add {R}." is made by hand inside one step; Underworld Coinsmith's "{W}{B}, Pay 1 life: Each
/// opponent loses 1 life." spends its lands and life. Where the last payment leaves P0 at 0 the
/// count includes it and suggests one fewer.
#[test]
fn a_period_paying_its_controllers_life_is_offered_at_its_hand_count() {
    let confluence = AssaultBoard {
        others: &["Mana Confluence"],
        ..UMBRA_FOUR
    };
    let assault: [AssaultRow; 4] = [
        (
            "Mana Confluence",
            confluence,
            &[],
            (0, 0),
            (18, 17),
            HandStop::GameEnds,
        ),
        (
            "Energy Field",
            confluence,
            &["Energy Field"],
            (0, 0),
            (18, 17),
            HandStop::GameEnds,
        ),
        (
            "three Treasures",
            AssaultBoard {
                treasures: 3,
                ..confluence
            },
            &[],
            (0, 0),
            (18, 17),
            HandStop::GameEnds,
        ),
        (
            "Hall of the Bandit Lord",
            AssaultBoard {
                others: &["Hall of the Bandit Lord"],
                ..UMBRA_FOUR
            },
            &[],
            (17, 0),
            (4, 4),
            HandStop::Spent,
        ),
    ];
    for (case, board, theirs, lives, offer, stop) in assault {
        let make = move |mode| {
            let mut hand = assault_hand(board, lives)(mode);
            let db = shared_card_db().expect("card db");
            for name in theirs {
                place(hand.runner.state_mut(), P1, name, db);
            }
            hand
        };
        assert_counted_offer(case, &make, offer, stop);
    }
    assert_counted_offer(
        "Hellkite Charger through Mana Confluence",
        &charger_hand(6, true, &["Mana Confluence"]),
        (19, 18),
        HandStop::GameEnds,
    );
    let coinsmith_lands: &'static [(&'static str, usize)] = &[("Plains", 4), ("Swamp", 4)];
    let in_step: [InStepRow; 5] = [
        (
            "Ogre from 20",
            "Treasonous Ogre",
            &[],
            (20, 20),
            mana_ability,
            (5, 5),
            HandStop::Spent,
        ),
        (
            "Ogre from 21",
            "Treasonous Ogre",
            &[],
            (21, 20),
            mana_ability,
            (6, 5),
            HandStop::GameEnds,
        ),
        (
            "Coinsmith",
            "Underworld Coinsmith",
            coinsmith_lands,
            (20, 20),
            other_ability,
            (3, 3),
            HandStop::Spent,
        ),
        (
            "Coinsmith, P1 at 3",
            "Underworld Coinsmith",
            coinsmith_lands,
            (20, 3),
            other_ability,
            (2, 2),
            HandStop::GameEnds,
        ),
        (
            "Coinsmith, P0 at 3",
            "Underworld Coinsmith",
            coinsmith_lands,
            (3, 20),
            other_ability,
            (2, 1),
            HandStop::GameEnds,
        ),
    ];
    let mut performances = Vec::new();
    for (case, card, lands, lives, pick, offer, stop) in in_step {
        let offers = assert_counted_offer(
            case,
            &in_step_hand(card, 0, lands, lives, pick),
            offer,
            stop,
        );
        performances.push((case, offers.iter().map(performance).collect::<Vec<_>>()));
    }
    // CR 605.3a + CR 603.3: the Ogre's repetition is its mana ability alone; the Coinsmith's
    // activates a non-mana ability.
    let mana_only = vec![Some(PeriodPerformance::ManaAbilitiesOnly)];
    let stack = vec![Some(PeriodPerformance::UsesTheStack)];
    assert_eq!(
        performances,
        [
            ("Ogre from 20", mana_only.clone()),
            ("Ogre from 21", mana_only),
            ("Coinsmith", stack.clone()),
            ("Coinsmith, P1 at 3", stack.clone()),
            ("Coinsmith, P0 at 3", stack),
        ]
    );
}

/// CR 104.3b + CR 704.5a + CR 733.2a: the Mana Confluence period with P0 at 19 life at the offer
/// frame is offered 19 repetitions, the nineteenth P0's own loss; a take of 19 ends the game where
/// the hand game ends it, and a declaration of 20 performs nothing.
#[test]
fn a_take_of_nineteen_at_nineteen_life_ends_the_game_where_the_hand_game_does() {
    let confluence = AssaultBoard {
        others: &["Mana Confluence"],
        ..UMBRA_FOUR
    };
    for offered in assert_counted_offer(
        "P0 at 21",
        &assault_hand(confluence, (21, 0)),
        (19, 18),
        HandStop::GameEnds,
    ) {
        assert_eq!(offered.players[0].life, 19);
        assert!(game_over(&taken(&offered, 19)));
    }
}

/// CR 118.3 + CR 122.1 + CR 733.2a: Walking Ballista's "Remove a +1/+1 counter from this
/// creature: It deals 1 damage to any target." spends counters nothing returns, and Aether Hub's
/// "{T}, Pay {E}: Add one mana of any color." spends energy; each is offered at the repetitions
/// its counters or energy pay for, P1's life binding first at 5. P1's own energy takes no part in
/// the period of the Hubs P0 taps (CR 107.14).
#[test]
fn a_period_spending_its_counters_or_energy_is_offered_at_its_hand_count() {
    assert_counted_offer(
        "Walking Ballista, 8 counters",
        &in_step_hand("Walking Ballista", 8, &[], (20, 20), ping_ability),
        (7, 7),
        HandStop::Spent,
    );
    assert_counted_offer(
        "Walking Ballista, P1 at 5",
        &in_step_hand("Walking Ballista", 30, &[], (20, 5), ping_ability),
        (4, 4),
        HandStop::GameEnds,
    );
    let hub = AssaultBoard {
        others: &["Aether Hub", "Aether Hub", "Aether Hub", "Aether Hub"],
        mountains: 1,
        ..UMBRA_FOUR
    };
    let make = move |mode| {
        let mut hand = assault_hand(hub, (0, 0))(mode);
        hand.runner.state_mut().players[0].energy = 4;
        hand.runner.state_mut().players[1].energy = 1;
        hand
    };
    for offered in assert_counted_offer("Aether Hub, 4 energy", &make, (2, 2), HandStop::Spent) {
        let WaitingFor::LoopShortcut { certificate, .. } = &offered.waiting_for else {
            unreachable!("assert_counted_offer returns offers")
        };
        let period = &certificate
            .per_cycle
            .as_ref()
            .expect("the offer carries its period")
            .period;
        let energy = &period.delta.energy;
        assert_eq!(energy.keys().copied().collect::<Vec<_>>(), vec![P0]);
        assert!(energy[&P0] < 0, "{energy:?}");
    }
}

/// CR 704.5a + CR 733.2a: Walking Ballista's pings take P1 from 5 one life at a time; the take of
/// the four offered ends the game in the counting loop, which the offer names from that last
/// repetition, and records P1's reason.
#[test]
fn a_counted_take_ending_the_game_records_its_reason() {
    let mut board = in_step_hand("Walking Ballista", 30, &[], (20, 5), ping_ability)(
        LoopDetectionMode::Interactive,
    );
    for _ in 0..2000 {
        if is_offer(board.runner.state()) {
            break;
        }
        (board.step)(&mut board.runner).expect("the board's next action");
    }
    let (count, _, certificate) = offered_parts(&board.runner);
    assert_eq!(count, IterationCount::Fixed(4), "reach");
    assert_eq!(
        (certificate.win_kind, certificate.win_kind_at),
        (Some(WinKind::LethalDamage), Some(4))
    );
    let events = take(&mut board.runner, 4);
    assert_eq!(
        losses_in(&events),
        [(P1, BTreeSet::from([LossReason::LifeTotal]))]
    );
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

/// CR 733.2a: a long count is the hand game's. The Mana Confluence period from 40 life: Spined
/// Wurm under Bear Umbra deals P1 7 a combat, and the combat that takes P1's life to 0 ends the
/// game. Walking Ballista with sixty counters against P1 at 200, one already removed before the
/// offer: a ping a counter.
#[test]
fn a_long_counted_period_is_offered_at_its_hand_count() {
    let confluence = AssaultBoard {
        others: &["Mana Confluence"],
        ..UMBRA_FOUR
    };
    let make = assault_hand(confluence, (40, 0));
    // CR 704.5a: the count is the combats P1's life at the offer survives, the last ending it.
    let life = offered_board(&make).players[1].life;
    let count = u32::try_from(life)
        .expect("P1 is alive at the offer")
        .div_ceil(7);
    assert_counted_offer(
        "Mana Confluence from 40",
        &make,
        (count, count),
        HandStop::GameEnds,
    );
    // CR 118.3 + CR 122.1: each ping removes one of the counters left at the offer.
    assert_counted_offer(
        "Walking Ballista, 60 counters",
        &in_step_hand("Walking Ballista", 60, &[], (20, 200), ping_ability),
        (59, 59),
        HandStop::Spent,
    );
}

/// CR 733.2a: a period whose spend changes from cycle to cycle is counted by what the reducer
/// performs, never by one period. Mana Confluence beside three Treasures pays life once the
/// Treasures are gone; Old Gnawbone's Treasures behind Wicker Warcrawler ("Whenever this creature
/// attacks or blocks, put a -1/-1 counter on it at end of combat.") shrink each combat; behind
/// Predator Ooze ("Whenever this creature attacks, put a +1/+1 counter on it.") they grow, and
/// P1's life binds at the seventeenth.
#[test]
fn a_period_whose_spend_changes_each_cycle_is_offered_at_its_hand_count() {
    let gnawbone = |attacker, treasures| AssaultBoard {
        others: &["Old Gnawbone"],
        attacker,
        aura: None,
        mountains: 0,
        treasures,
    };
    assert_counted_offer(
        "Wicker Warcrawler",
        &assault_hand(gnawbone("Wicker Warcrawler", 5), (0, 0)),
        (2, 2),
        HandStop::Spent,
    );
    assert_counted_offer(
        "Predator Ooze",
        &assault_hand(gnawbone("Predator Ooze", 20), (0, 0)),
        (17, 17),
        HandStop::GameEnds,
    );
}

/// CR 733.2a: Hellkite Charger ("Whenever this creature attacks, you may pay {5}{R}{R}. If you
/// do, untap all attacking creatures and after this phase, there is an additional combat phase.")
/// without Bear Umbra pays from fourteen Mountains nothing untaps, so one repetition is left at
/// its second combat and it is offered at one.
#[test]
fn a_hellkite_charger_period_with_one_repetition_left_is_offered_at_one() {
    assert_counted_offer(
        "fourteen Mountains",
        &charger_hand(14, false, &[]),
        (1, 1),
        HandStop::Spent,
    );
}

/// `offered` with every serialized `deliverable_capacity` raised to `capacity`.
fn with_capacity(offered: &GameState, capacity: u32) -> GameState {
    fn raise(value: &mut serde_json::Value, capacity: u32) {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(field) = map.get_mut("deliverable_capacity") {
                    *field = serde_json::json!(capacity);
                }
                map.values_mut().for_each(|child| raise(child, capacity));
            }
            serde_json::Value::Array(items) => {
                items.iter_mut().for_each(|child| raise(child, capacity))
            }
            _ => {}
        }
    }
    let mut json = serde_json::to_value(offered).expect("serializes");
    raise(&mut json, capacity);
    serde_json::from_value(json).expect("loads")
}

/// CR 733.2a: a counted take answers to the replay. A declaration the reducer cannot perform in
/// full is refused whole, never delivered short, even against an offer whose serialized capacity
/// was raised: Walking Ballista declared one past its counters, with eight and with sixty.
#[test]
fn a_counted_declaration_the_replay_cannot_perform_is_refused_whole() {
    for (counters, life, count) in [(8, 20, 7), (60, 200, 59)] {
        let make = in_step_hand("Walking Ballista", counters, &[], (20, life), ping_ability);
        for offered in
            assert_counted_offer("Walking Ballista", &make, (count, count), HandStop::Spent)
        {
            let raised = with_capacity(&offered, count + 1);
            let mut declined = GameRunner::from_state(raised.clone());
            act(&mut declined, GameAction::DeclineShortcut);
            let mut over = GameRunner::from_state(raised);
            act(
                &mut over,
                GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(count + 1),
                    template: None,
                },
            );
            while matches!(
                over.state().waiting_for,
                WaitingFor::RespondToShortcut { .. }
            ) {
                act(
                    &mut over,
                    GameAction::RespondToShortcut {
                        response: ShortcutResponse::Accept,
                    },
                );
            }
            let mut declined = declined.state().clone();
            declined.loop_detection = LoopDetectionMode::Off;
            let differs = differing_fields(over.state(), &declined);
            assert!(differs.is_empty(), "{counters} counters: {differs:?}");
        }
    }
}

/// CR 733.2a: an offer follows one performed period, and a declined counted offer is offered again
/// after the next one, at the count left: Walking Ballista, Bear Umbra's six Treasures, and
/// Treasonous Ogre by hand.
#[test]
fn a_declined_counted_offer_is_offered_again_at_the_count_left() {
    let six = AssaultBoard {
        treasures: 6,
        ..UMBRA_FOUR
    };
    let boards: [(&str, MakeHand, u32); 3] = [
        (
            "Walking Ballista",
            Box::new(in_step_hand(
                "Walking Ballista",
                8,
                &[],
                (20, 20),
                ping_ability,
            )),
            7,
        ),
        ("six Treasures", Box::new(assault_hand(six, (0, 0))), 4),
        (
            "Treasonous Ogre",
            Box::new(in_step_hand(
                "Treasonous Ogre",
                0,
                &[],
                (20, 20),
                mana_ability,
            )),
            5,
        ),
    ];
    for (case, make, count) in boards {
        let mode = LoopDetectionMode::Interactive;
        let mut board = make(mode);
        let mut counts = Vec::new();
        for _ in 0..4000 {
            let state = board.runner.state();
            if game_over(state) || state.active_player != P0 {
                break;
            }
            if let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for {
                counts.push(schema.deliverable_capacity);
                act(&mut board.runner, GameAction::DeclineShortcut);
            } else {
                (board.step)(&mut board.runner).expect("the board's next action");
            }
        }
        assert_eq!(
            counts,
            (1..=count).rev().collect::<Vec<_>>(),
            "{case}, {mode:?}"
        );
    }
}

/// CR 733.2a: drives `make` in each mode until it leaves P0's turn, asserting it is never offered,
/// that it ends where the same actions end with detection off, and that the confirmer's
/// refusals on the way are `refusals`, each first seen in that order.
fn assert_refused(
    case: &str,
    make: &dyn Fn(LoopDetectionMode) -> HandBoard,
    refusals: &[OfferRefusal],
) {
    let mode = LoopDetectionMode::Interactive;
    let mut board = make(mode);
    let mut seen: Vec<OfferRefusal> = Vec::new();
    let mut actions = 0;
    while actions < 1500 {
        let state = board.runner.state();
        assert!(!is_offer(state), "{case}, {mode:?}: offered");
        if game_over(state) || state.active_player != P0 {
            break;
        }
        if matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0) {
            for (_, verdict) in confirm_for_tests(state) {
                if let Err(refusal) = verdict {
                    if !seen.contains(&refusal) {
                        seen.push(refusal);
                    }
                }
            }
        }
        (board.step)(&mut board.runner).expect("the board's next action");
        actions += 1;
    }
    assert_eq!(seen, refusals, "{case}, {mode:?}");
    let mut undetected = make(LoopDetectionMode::Off);
    for _ in 0..actions {
        (undetected.step)(&mut undetected.runner).expect("the board's next action");
    }
    let differs = differing_fields(board.runner.state(), undetected.runner.state());
    assert!(differs.is_empty(), "{case}, {mode:?}: {differs:?}");
}

/// CR 733.2a: periods the counted road does not take. Ingris Stingerquill's "{4}: Create a 2/2
/// colorless Wizard Soldier creature token named Cadet. Then creatures you control gain haste
/// until end of turn." mints a token class, so the reproduced-token arm answers its pairs and
/// refuses both on the board; Shivan Dragon's "{R}: This creature gets +1/+0 until end of turn."
/// spends Mountains toward no axis.
#[test]
fn periods_the_counted_road_does_not_take_stay_refused() {
    assert_refused(
        "Ingris Stingerquill",
        &in_step_hand(
            "Ingris Stingerquill",
            0,
            &[("Mountain", 12)],
            (20, 20),
            other_ability,
        ),
        &[
            OfferRefusal::Cover(ObjectGrowthVerdict::FodderGrowth([
                vec![FodderCoverRefusal::BoardCover],
                vec![FodderCoverRefusal::BoardCover],
            ])),
            OfferRefusal::IllegalReplayedPlay,
        ],
    );
    assert_refused(
        "Shivan Dragon",
        &in_step_hand(
            "Shivan Dragon",
            0,
            &[("Mountain", 5)],
            (20, 20),
            other_ability,
        ),
        &[OfferRefusal::NoAxis, OfferRefusal::IllegalReplayedPlay],
    );
}

/// CR 733.2a + CR 614.1a: Burning-Tree Shaman ("Whenever a player activates an ability that isn't
/// a mana ability, this creature deals 1 damage to that player.") costs the Basalt Monolith +
/// Power Artifact period 1 life a cycle until Angel's Grace ("... Until end of turn, damage that
/// would reduce your life total to less than 1 reduces it to 1 instead.") holds the total at 1.
/// While a cycle costs life the period is counted, and since the floor lets nothing end the count
/// it is the shortcut's most; from the first frame whose cycles cost nothing the period repeats
/// without bound, whether the counted offers were declined or the first was taken.
#[test]
fn a_period_costing_life_is_counted_until_a_floor_holds_the_life_total() {
    let Some(db) = shared_card_db() else { return };
    for take_first in [false, true] {
        let offers: Vec<_> = floor_offers(db, take_first)
            .0
            .into_iter()
            .map(|(life, capacity, _)| (life, capacity))
            .collect();
        let expected: &[(i32, Option<u32>)] = if take_first {
            &[(4, Some(1000)), (1, None), (1, None), (1, None)]
        } else {
            &[(4, Some(1000)), (3, Some(1000)), (2, None), (1, None)]
        };
        assert_eq!(offers[..4], *expected, "take first: {take_first}");
    }
}

type FloorOffers = (
    Vec<(i32, Option<u32>, IterationCount)>,
    Vec<engine::game::perf_counters::TakeCostRecord>,
);

/// The Basalt Monolith + Power Artifact period beside Burning-Tree Shaman and Angel's Grace, P0
/// at 5, played through four untap cycles with every offer declined or, with `take_first`, its
/// first offer taken: each offer's life total, bounded capacity and count, and the take records.
fn floor_offers(db: &CardDatabase, take_first: bool) -> FloorOffers {
    let from = engine::game::perf_counters::take_cost_records().len();
    let (mut runner, basalt, mana, untap) = basalt_board(db);
    let mut offers = Vec::new();
    for _ in 0..4 {
        for index in [mana, untap] {
            activate(&mut runner, basalt, index);
            settle(&mut runner, &|_| 0);
            let state = runner.state();
            if let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for {
                let capacity = schema.deliverable_capacity;
                offers.push((
                    state.players[0].life,
                    schema.is_bounded().then_some(capacity),
                    schema.iteration_count.clone(),
                ));
                if take_first && offers.len() == 1 {
                    take(&mut runner, capacity);
                    assert_eq!(runner.state().players[0].life, 1);
                } else {
                    act(&mut runner, GameAction::DeclineShortcut);
                    // An offer can stand at a window with the untap still on the stack.
                    settle(&mut runner, &|_| 0);
                }
            }
        }
    }
    (
        offers,
        engine::game::perf_counters::take_cost_records().split_off(from),
    )
}

/// The Basalt Monolith + Power Artifact board of [`floor_offers`] with Angel's Grace resolved;
/// the Monolith and its mana and untap abilities.
fn basalt_board(db: &CardDatabase) -> (GameRunner, ObjectId, usize, usize) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 5);
    let basalt = scenario.add_real_card(P0, "Basalt Monolith", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let grace = scenario.add_real_card(P0, "Angel's Grace", Zone::Hand, db);
    scenario.add_real_card(P1, "Burning-Tree Shaman", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Wastes", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let power = place(runner.state_mut(), P0, "Power Artifact", db);
    attach_to(runner.state_mut(), power, basalt);
    cast(&mut runner, grace, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &|_| 0);
    let mana = ability(runner.state(), basalt, true);
    let untap = ability(runner.state(), basalt, false);
    (runner, basalt, mana, untap)
}

/// CR 119.4 + CR 733.2a: Aggravated Assault paid by hand through Treasonous Ogre ("Pay 3 life:
/// Add {R}.") beside Sinister Monolith ("At the beginning of combat on your turn, each opponent
/// loses 1 life and you gain 1 life."). Each Ogre activation after the first inside a main phase
/// is a period of its own, offered at the payments P0's life leaves; the carried combat span,
/// whose hand activations the replay would make in a later step, is never offered. Without the
/// Monolith nothing returns life and nothing is carried.
#[test]
fn a_period_fed_by_an_each_opponent_drain_is_offered_inside_its_step() {
    let db = shared_card_db().expect("card db");
    let boards = [
        (&["Treasonous Ogre", "Sinister Monolith"][..], true),
        (&["Treasonous Ogre"][..], false),
    ];
    for (others, carries) in boards {
        let board = AssaultBoard {
            others,
            attacker: "Spined Wurm",
            aura: None,
            mountains: 0,
            treasures: 0,
        };
        let mode = LoopDetectionMode::Interactive;
        let case = format!("{others:?}, {mode:?}");
        let (mut runner, mut drive) =
            assault_board(board, Phase::PreCombatMain, AssaultPay::Hand, mode, db);
        runner.state_mut().players[0].life = 80;
        let state = runner.state();
        let ogre = state
            .battlefield
            .iter()
            .copied()
            .find(|id| state.objects[id].name == "Treasonous Ogre")
            .expect("the Ogre");
        let (mut offers, mut most_carried, mut first_offer) = (Vec::new(), 0, None);
        for _ in 0..4000 {
            let state = runner.state();
            if state.active_player != P0 || game_over(state) {
                break;
            }
            most_carried = most_carried.max(carried(state).len());
            if let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for {
                assert_eq!(
                    play_trace_view(state)
                        .and_then(|view| view.offered)
                        .map(|span| span.source),
                    Some(SpanSource::Window),
                    "{case}"
                );
                let life = i64::from(state.players[0].life);
                offers.push((life, schema.deliverable_capacity));
                first_offer.get_or_insert_with(|| state.clone());
                act(&mut runner, GameAction::DeclineShortcut);
                continue;
            }
            if assault_window(state)
                && drive.activated_at != Some(combats_begun(state))
                && state.players[0].mana_pool.total() < ASSAULT_COST
                && state.players[0].life > 3
            {
                let ability_index = ability(state, ogre, true);
                act(
                    &mut runner,
                    GameAction::ActivateAbility {
                        source_id: ogre,
                        ability_index,
                        payment_mode: CastPaymentMode::Auto,
                    },
                );
            } else {
                assault_step(&mut runner, &mut drive);
            }
        }
        assert!(drive.activations >= 2, "reach: {case} activates twice");
        assert_eq!(most_carried > 0, carries, "{case} carries {most_carried}");
        assert!(!offers.is_empty(), "{case}");
        for (life, count) in offers {
            // CR 119.4: three life is paid while three is left.
            assert_eq!(i64::from(count), life / 3, "{case} at {life}");
        }
        let offer: GameState = first_offer.expect("an offer");
        let (taken, counted) = take_both_ways(&offer, 6);
        let paid = |state: &GameState| {
            let player = &state.players[0];
            (
                state.phase,
                player.life,
                player.mana_pool.count_color(ManaType::Red),
            )
        };
        let (phase, life, red) = paid(&offer);
        // CR 119.4 + CR 605.3b: six activations pay 18 life and add six {R} inside the step.
        assert_eq!(paid(&taken), (phase, life - 18, red + 6), "{case}");
        assert!(counted.applied > 0, "{case}");
        engine::game::perf_counters::take_repetition_captures();
        engine::game::perf_counters::arm_repetition_capture();
        {
            let _every = engine::game::period_batch::PerformEveryRepetition::enter();
            take_recorded(&mut offer.clone(), 3);
        }
        let captures = engine::game::perf_counters::take_repetition_captures();
        let slice =
            engine::analysis::repetition_delta::slice_between(&captures[0].start, &captures[0].end)
                .expect("one turn");
        assert!(
            slice.nodes.iter().any(|node| matches!(
                node.kind,
                engine::types::resolved_commands::RulesExecutionNodeKind::ActivatedMana { source }
                    if source.object_id == ogre
            )),
            "{case}: the Ogre pays the repetition's mana"
        );
    }
}

/// What a take changed on one preview family and seat, read off the boards before and after it.
fn take_change(
    offered: &GameState,
    after: &GameState,
    family: InteractionShortcutPreviewFamily,
    player: Option<u8>,
) -> i64 {
    let counters = |state: &GameState| -> i64 {
        state
            .battlefield
            .iter()
            .map(|id| {
                state.objects[id]
                    .counters(Reader::Outside)
                    .values()
                    .map(|n| i64::from(*n))
                    .sum::<i64>()
            })
            .sum()
    };
    match (family, player) {
        (InteractionShortcutPreviewFamily::Life, Some(seat)) => i64::from(
            after.players[usize::from(seat)].life - offered.players[usize::from(seat)].life,
        ),
        (InteractionShortcutPreviewFamily::Combats, None) => {
            i64::from(combats_begun(after)) - i64::from(combats_begun(offered))
        }
        (InteractionShortcutPreviewFamily::Counters, None) => counters(after) - counters(offered),
        other => panic!("a preview family this row does not read: {other:?}"),
    }
}

/// CR 733.2a: the count picker states no magnitude for a counted offer's counts. Predator Ooze ("Whenever this creature attacks, put a +1/+1 counter on it.") deals
/// one more each period and Mana Confluence's last payment ends the game before its combat, so a
/// count's consequence is no multiple of one period's.
#[test]
fn a_counted_offer_previews_only_what_its_take_performs() {
    let gnawbone = |attacker, treasures| AssaultBoard {
        others: &["Old Gnawbone"],
        attacker,
        aura: None,
        mountains: 0,
        treasures,
    };
    let confluence = AssaultBoard {
        others: &["Mana Confluence"],
        ..UMBRA_FOUR
    };
    let boards: [(&str, MakeHand); 2] = [
        (
            "Predator Ooze",
            Box::new(assault_hand(gnawbone("Predator Ooze", 20), (0, 0))),
        ),
        (
            "Mana Confluence",
            Box::new(assault_hand(confluence, (0, 0))),
        ),
    ];
    for (case, make) in boards {
        let mode = LoopDetectionMode::Interactive;
        let mut board = make(mode);
        for _ in 0..2000 {
            if is_offer(board.runner.state()) {
                break;
            }
            (board.step)(&mut board.runner).expect("the board's next action");
        }
        let offered = board.runner.state().clone();
        let WaitingFor::LoopShortcut { schema, .. } = &offered.waiting_for else {
            panic!("{case}, {mode:?}: not offered");
        };
        let capacity = schema.deliverable_capacity;
        assert_ne!(
            take_change(
                &offered,
                &taken(&offered, capacity),
                InteractionShortcutPreviewFamily::Life,
                Some(1),
            ),
            0,
            "{case}, {mode:?}: the take moves P1's life, a magnitude a preview could state"
        );
        let mut bound = offered.clone();
        bind_interaction_authority(&mut bound, InteractionSessionId("preview".to_string()))
            .expect("bind");
        let view = derive_viewer_interaction(&bound, &filter_state_for_viewer(&bound, P0), P0);
        let Some(InteractionOpportunityResponse::Schema {
            spec: InteractionResponseSpec::Shortcut { preview, .. },
            ..
        }) = view.opportunities.first().map(|o| &o.response)
        else {
            panic!("{case}, {mode:?}: no shortcut opportunity");
        };
        assert!(
            !preview.is_empty(),
            "{case}, {mode:?}: elements are published"
        );
        for element in preview {
            assert!(
                element.entries.is_empty(),
                "{case}, {mode:?}: a take of {} is previewed {:?}",
                element.count,
                element.entries
            );
        }
    }
}

/// `make` played by hand in `mode` to its first offer.
fn hand_offer(make: &dyn Fn(LoopDetectionMode) -> HandBoard, mode: LoopDetectionMode) -> GameState {
    let mut board = make(mode);
    for _ in 0..2000 {
        if is_offer(board.runner.state()) {
            return board.runner.state().clone();
        }
        (board.step)(&mut board.runner).expect("the board's next action");
    }
    panic!("{mode:?}: not offered");
}

/// CR 104.3b + CR 733.2a: Walking Ballista ("Remove a +1/+1 counter from this creature: It deals 1
/// damage to any target.") with eight counters, aiming each ping at P1 at 3 life under Platinum
/// Angel ("You can't lose the game and your opponents can't win the game."), is declared through
/// the interaction response at its whole count, and the take is the one the engine performs.
#[test]
fn a_counted_declaration_aiming_at_a_seat_is_accepted_through_the_response_path() {
    let make = |mode| {
        let mut hand = in_step_hand("Walking Ballista", 8, &[], (20, 3), ping_ability)(mode);
        let db = shared_card_db().expect("card db");
        place(hand.runner.state_mut(), P1, "Platinum Angel", db);
        hand
    };
    let mode = LoopDetectionMode::Interactive;
    let offered = hand_offer(&make, mode);
    let WaitingFor::LoopShortcut { schema, .. } = &offered.waiting_for else {
        unreachable!("hand_offer")
    };
    assert_eq!(schema.deliverable_capacity, 7, "{mode:?}");
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let submission = InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Shortcut {
            decision: InteractionShortcutDecision::Fixed { iterations: 7 },
            pins: points
                .iter()
                .map(|point| InteractionShortcutPin {
                    group: point.group,
                    choice_ids: point.candidate_ids.clone(),
                    amounts: Vec::new(),
                })
                .collect(),
        },
    };
    assert!(
        matches!(
            resolve_interaction_response(&bound, P0, &submission),
            Ok(GameAction::DeclareShortcut {
                template: Some(_),
                ..
            })
        ),
        "{mode:?}: the response mints a templated declaration"
    );
    let mut declared = bound.clone();
    assert!(
        submit_interaction(&mut declared, P0, submission).is_ok(),
        "{mode:?}: the response is accepted"
    );
    let mut runner = GameRunner::from_state(declared);
    accept(&mut runner);
    let after = runner.state();
    assert!(
        after.players[1].life < 0 && eliminated(after).is_empty(),
        "{mode:?}: reach: P1 at {} under the Angel",
        after.players[1].life
    );
    let mut reference = taken(&bound, 7);
    reference.loop_detection = LoopDetectionMode::Off;
    let differs = differing_fields(after, &reference);
    assert!(differs.is_empty(), "{mode:?}: differs in {differs:?}");
}

/// CR 104.2a + CR 733.2a: a counted offer names how the game ends only at the count whose take
/// ends it with its proposer the winner. Twenty Treasures and Treasonous Ogre from 20 run out with
/// the game on, and Mana Confluence's last payment ends it with P0 the loser, so none names an
/// outcome; Bear Umbra and six Treasures against P1 at 22 end it at their second repetition, named
/// at that count on the offer and on the proposal declaring it.
#[test]
fn a_counted_offer_states_no_outcome_its_take_does_not_produce() {
    let six = AssaultBoard {
        treasures: 6,
        ..UMBRA_FOUR
    };
    let confluence = AssaultBoard {
        others: &["Mana Confluence"],
        ..UMBRA_FOUR
    };
    let boards: [(&str, MakeHand, u32, bool, Option<WinKind>); 4] = [
        (
            "twenty Treasures",
            Box::new(assault_hand(on_treasures(&[], "Spined Wurm"), (0, 0))),
            2,
            false,
            None,
        ),
        (
            "Ogre from 20",
            Box::new(in_step_hand(
                "Treasonous Ogre",
                0,
                &[],
                (20, 20),
                mana_ability,
            )),
            5,
            false,
            None,
        ),
        (
            "Mana Confluence",
            Box::new(assault_hand(confluence, (0, 0))),
            18,
            true,
            None,
        ),
        (
            "Bear Umbra, P1 at 22",
            Box::new(assault_hand(six, (0, 22))),
            2,
            true,
            Some(WinKind::LethalDamage),
        ),
    ];
    for (case, make, count, ends, ending) in boards {
        let mode = LoopDetectionMode::Interactive;
        let case = format!("{case}, {mode:?}");
        let offered = hand_offer(&*make, mode);
        let WaitingFor::LoopShortcut {
            certificate,
            schema,
            ..
        } = &offered.waiting_for
        else {
            unreachable!("hand_offer")
        };
        assert_eq!(schema.deliverable_capacity, count, "{case}");
        assert_eq!(
            (
                game_over(&taken(&offered, count)),
                game_over(&taken(&offered, count - 1))
            ),
            (ends, false),
            "{case}: reach"
        );
        let named = (ending, ending.map(|_| count));
        assert_eq!(
            (certificate.win_kind, certificate.win_kind_at),
            named,
            "{case}"
        );
        assert!(certificate.unbounded.is_empty(), "{case}");
        let declared = proposed(offered.clone(), count);
        let WaitingFor::RespondToShortcut { proposal, .. } = &declared.waiting_for else {
            unreachable!("proposed")
        };
        assert_eq!((proposal.win_kind, proposal.win_kind_at), named, "{case}");
    }
}

/// CR 104.2a + CR 704.5a + CR 704.5c + CR 733.2a: Kilo, Apogee Mind ("Whenever Kilo becomes
/// tapped, proliferate.") tapped by Relic of Legends and untapped by Freed from the Real, with
/// Scheming Aspirant ("Whenever you proliferate, each opponent loses 2 life and you gain 2
/// life."): the counted offer names the reason P1 leaves for. Offered at 2 life and 8 poison, life
/// reaches 0 at 9 poison; offered at 3 and 8, poison reaches 10 at 1; offered at 2 and 9, poison
/// reaches 10 before the drain resolves.
#[test]
fn a_counted_offer_names_the_threshold_its_ending_crosses() {
    let Some(db) = shared_card_db() else { return };
    for (offered_at, repetitions, expected, reason) in [
        ((2, 8), 1, WinKind::LethalDamage, LossReason::LifeTotal),
        ((3, 8), 2, WinKind::PoisonLoss, LossReason::Poison),
        ((2, 9), 1, WinKind::PoisonLoss, LossReason::Poison),
    ] {
        let mut runner = kilo_offer(GameScenario::new(), &[(22, 0), offered_at], &[P1], db);
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(count, IterationCount::Fixed(repetitions), "{offered_at:?}");
        assert_eq!(predicted_winner(&runner), Some(P0), "{offered_at:?}");
        assert_eq!(certificate.win_kind, Some(expected), "{offered_at:?}");
        let events = take(&mut runner, repetitions);
        assert_eq!(
            losses_in(&events),
            [(P1, BTreeSet::from([reason]))],
            "{offered_at:?}"
        );
    }
}

/// Phyrexian Altar recurring Gravecrawler as `altar_board_at` builds it, with Ms. Bumbleflower
/// ("Whenever you cast a spell, target opponent draws a card. …") and `victim`'s library at three
/// cards; every other library holds ten.
fn bumbleflower_board(
    mut scenario: GameScenario,
    lives: &[i32],
    victim: PlayerId,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    scenario.at_phase(Phase::PreCombatMain);
    for (seat, life) in lives.iter().enumerate() {
        scenario.with_life(PlayerId(seat as u8), *life);
    }
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Ms. Bumbleflower", Zone::Battlefield, db);
    for seat in 0..lives.len() {
        let seat = PlayerId(seat as u8);
        let cards = if seat == victim { 3 } else { 10 };
        for _ in 0..cards {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    (runner, altar, gravecrawler)
}

/// Casts Gravecrawler and sacrifices it to the Altar, Bumbleflower aiming its draw at `victim`,
/// until the engine offers the loop.
fn deck_to_offer(
    runner: &mut GameRunner,
    altar: ObjectId,
    gravecrawler: ObjectId,
    victim: PlayerId,
) {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action)
            + chooses_color(ManaType::Black)(action)
            + 4 * i32::from(matches!(
                action,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(seat))
                } if *seat == victim
            ))
    };
    for _ in 0..4 {
        cast(runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(runner, &score);
        if is_offer(runner.state()) {
            return;
        }
        let index = ability(runner.state(), altar, true);
        activate(runner, altar, index);
        settle(runner, &score);
        if is_offer(runner.state()) {
            return;
        }
    }
    panic!("not offered: {:?}", latest_verdict(runner.state()));
}

/// CR 704.5b: Bumbleflower makes the victim draw from an empty library, and the offer names that
/// decking; CR 810.8a: in Two-Headed Giant the victim's teammate loses with it, carrying its reason.
#[test]
fn a_decking_take_records_its_reason_for_each_leaving_seat() {
    let Some(db) = shared_card_db() else { return };
    let decked = BTreeSet::from([LossReason::DrewFromEmptyLibrary]);
    for (case, scenario, lives, victim, expected) in [
        (
            "two players",
            GameScenario::new(),
            &[20, 20][..],
            P1,
            vec![(P1, decked.clone())],
        ),
        (
            "Two-Headed Giant",
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
            &[30, -3, 15, 15][..],
            P2,
            vec![(P2, decked.clone()), (P3, decked.clone())],
        ),
    ] {
        let (mut runner, altar, gravecrawler) = bumbleflower_board(scenario, lives, victim, db);
        deck_to_offer(&mut runner, altar, gravecrawler, victim);
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(count, IterationCount::Fixed(1), "{case}: reach");
        assert_eq!(certificate.win_kind, Some(WinKind::Decking), "{case}");
        assert_eq!(predicted_winner(&runner), Some(P0), "{case}");
        let events = take(&mut runner, 1);
        assert_eq!(losses_in(&events), expected, "{case}");
    }
}

/// Cycles the Altar + Gravecrawler period like [`drive_altar_offers`], noting P0's library at each
/// offer.
fn drive_altar_offers_noting_p0(
    runner: &mut GameRunner,
    pair: (ObjectId, ObjectId),
    cycles: usize,
    declines: impl Fn(&GameState) -> bool,
) -> Vec<(usize, LoopCertificate)> {
    let libraries = std::cell::RefCell::new(Vec::new());
    let offers = drive_altar_offers(runner, pair, cycles, |state| {
        libraries.borrow_mut().push(state.players[0].library.len());
        declines(state)
    });
    libraries
        .into_inner()
        .into_iter()
        .zip(offers.into_iter().map(|(_, certificate)| certificate))
        .collect()
}

/// CR 701.17a + CR 701.17b + CR 704.5b + CR 733.2a: Liliana the Repentant ("Whenever another
/// creature or planeswalker you control enters, mill two cards.") mills P0 two cards each time
/// Gravecrawler enters. Milling never loses the game, so the period is offered without end while
/// the library holds a card, its last two included, and has no axis once it is empty.
#[test]
fn a_liliana_self_mill_period_is_offered_without_end() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Liliana the Repentant"), db);
    let offers = drive_altar_offers_noting_p0(&mut runner, (altar, gravecrawler), 8, |state| {
        state.players[0].library.len() > 2
    });
    let libraries: Vec<usize> = offers.iter().map(|(library, _)| *library).collect();
    assert_eq!(libraries, [8, 6, 4, 2], "reach: two cards a cycle");
    for (library, certificate) in &offers {
        assert_eq!(
            certificate.unbounded,
            [ResourceAxis::LibraryDelta(P0), ResourceAxis::Casts],
            "library {library}"
        );
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
    act(&mut runner, GameAction::DeclineShortcut);
    settle(&mut runner, &|action| 2 * names(&[gravecrawler])(action));
    for cycle in 0..2 {
        altar_cycle(&mut runner, altar, gravecrawler);
        assert!(!is_offer(runner.state()), "cycle {cycle}");
    }
    assert_eq!(runner.state().players[0].library.len(), 0);
    assert_eq!(latest_verdict(runner.state()), Err(OfferRefusal::NoAxis));
}

/// CR 701.17b: a take of more repetitions than the library lasts mills what it holds and stops at
/// P0's priority.
#[test]
fn a_take_of_a_liliana_self_mill_period_mills_what_the_library_holds() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Liliana the Repentant"), db);
    drive_altar_offers(&mut runner, (altar, gravecrawler), 8, |_| false);
    let state = runner.state();
    let (library, graveyard) = (
        state.players[0].library.len(),
        state.players[0].graveyard.len(),
    );
    assert!(library > 0, "reach: the offer's library holds cards");
    take(&mut runner, (library / 2 + 2) as u32);
    let state = runner.state();
    assert_eq!(state.players[0].library.len(), 0);
    assert_eq!(state.players[0].graveyard.len(), graveyard + library);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "{}",
        state.waiting_for.variant_name()
    );
}

/// CR 701.17b: Altar of the Brood's period is offered at P1's last card, whose first repetition
/// mills it and whose later ones mill none; at an empty library it has no axis.
#[test]
fn an_altar_of_the_brood_period_is_offered_at_the_last_card() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Altar of the Brood"), db);
    let offers = drive_altar_offers(&mut runner, (altar, gravecrawler), 12, |state| {
        state.players[1].library.len() > 1
    });
    let (library, certificate) = offers.last().expect("an offer");
    assert_eq!(*library, 1);
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::LibraryDelta(P1), ResourceAxis::Casts]
    );
    act(&mut runner, GameAction::DeclineShortcut);
    settle(&mut runner, &|action| 2 * names(&[gravecrawler])(action));
    altar_cycle(&mut runner, altar, gravecrawler);
    assert!(!is_offer(runner.state()));
    assert_eq!(runner.state().players[1].library.len(), 0);
    assert_eq!(latest_verdict(runner.state()), Err(OfferRefusal::NoAxis));
}

/// CR 701.17b + CR 733.2a: beside Altar of the Brood, Liliana the Repentant's period mills both
/// libraries; it is offered on both while P0's holds a card, and on P1's once P0's is empty.
#[test]
fn a_liliana_beside_altar_of_the_brood_is_offered_before_and_after_the_casters_library_empties() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board(Some("Liliana the Repentant"), db);
    place(runner.state_mut(), P0, "Altar of the Brood", db);
    let offers = drive_altar_offers_noting_p0(&mut runner, (altar, gravecrawler), 12, |state| {
        !state.players[0].library.is_empty()
    });
    let (first_library, first) = &offers[0];
    assert!(*first_library > 0, "{offers:?}");
    assert_eq!(
        first.unbounded,
        [
            ResourceAxis::LibraryDelta(P0),
            ResourceAxis::LibraryDelta(P1),
            ResourceAxis::Casts
        ]
    );
    let (library, last) = offers.last().expect("an offer");
    assert_eq!(*library, 0);
    assert_eq!(
        last.unbounded,
        [ResourceAxis::LibraryDelta(P1), ResourceAxis::Casts]
    );
    assert_eq!(last.win_kind, Some(WinKind::Advantage));
}

/// CR 118.3 + CR 701.17b: Millikin ("{T}, Mill a card: Add {C}.") untapped by Intruder Alarm
/// ("Whenever a creature enters, untap all creatures.") pays a mill each cycle, which can't be
/// paid from an empty library, so the period is counted to P0's library.
#[test]
fn a_period_whose_cost_mills_is_counted_to_the_library() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = millikin_offer(db);
    let state = runner.state();
    let library = state.players[0].library.len();
    let WaitingFor::LoopShortcut {
        schema,
        certificate,
        ..
    } = &state.waiting_for
    else {
        panic!("an offer: {:?}", latest_verdict(state));
    };
    assert!(library > 0, "reach: the offer's library holds cards");
    assert_eq!(
        schema.iteration_count,
        IterationCount::Fixed(library as u32)
    );
    assert_eq!(schema.deliverable_capacity, library as u32);
    assert!(
        certificate.unbounded.is_empty(),
        "{:?}",
        certificate.unbounded
    );
    let counted = engine::game::perf_counters::period_batch_counters();
    take(&mut runner, library as u32);
    let counted = engine::game::perf_counters::period_batch_counters().since(counted);
    assert!(counted.applied > 0, "{counted:?}");
    let state = runner.state();
    assert_eq!(state.players[0].library.len(), 0);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "{}",
        state.waiting_for.variant_name()
    );
}

/// Millikin, Intruder Alarm, Gravecrawler, Walking Corpse and Phyrexian Altar with eight Swamps in
/// each library, cycled to its first offer.
fn millikin_offer(db: &CardDatabase) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    let millikin = scenario.add_real_card(P0, "Millikin", Zone::Battlefield, db);
    for card in ["Intruder Alarm", "Swamp"] {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    'cycles: for _ in 0..6 {
        for play in 0..3 {
            match play {
                0 => {
                    // CR 605.1a: a cost that mills makes Millikin's ability not a mana ability.
                    let index = ability(runner.state(), millikin, false);
                    activate(&mut runner, millikin, index);
                }
                1 => cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto),
                _ => {
                    let index = ability(runner.state(), altar, true);
                    activate(&mut runner, altar, index);
                }
            }
            settle(&mut runner, &score);
            if is_offer(runner.state()) {
                break 'cycles;
            }
        }
    }
    runner
}

/// The offer's counted signature, asserted `OneRepetition` with `P0`'s library moving by
/// `library_delta`, P0 the turn player in its precombat main phase.
fn assert_counted_draw_offer(state: &GameState, library_delta: i64) {
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        panic!("an offer, got {:?}", state.waiting_for);
    };
    let signature = certificate
        .per_cycle
        .as_ref()
        .expect("the counted offer states its first repetition");
    assert_eq!(signature.scope, SignatureScope::OneRepetition);
    assert_eq!(
        signature.period.delta.library_delta.get(&P0),
        Some(&library_delta)
    );
    assert_eq!(
        (state.phase, state.active_player),
        (Phase::PreCombatMain, P0)
    );
}

/// The AI's answers at the offer, asserted to be one declare beside the decline; that declare.
fn ai_declare(state: &GameState) -> GameAction {
    let actions = engine::ai_support::legal_actions(state);
    let [declare @ GameAction::DeclareShortcut { .. }, GameAction::DeclineShortcut] =
        actions.as_slice()
    else {
        panic!("one declare beside the decline, got {actions:?}");
    };
    declare.clone()
}

/// Dispatches `declare` with every opponent accepting.
fn take_declared(runner: &mut GameRunner, declare: GameAction) {
    act_events(runner, declare);
    accept(runner);
    assert!(!eliminated(runner.state()).contains(&P0));
}

/// CR 118.3 + CR 504.1 + CR 704.5b: a period whose cost mills a card is declared at the most
/// repetitions after which the proposer keeps the card its next draw step takes, read from the
/// counting replay's record, its closed-form repetitions included.
#[test]
fn a_counted_mill_whose_rest_is_applied_declares_the_count_that_keeps_its_next_draw() {
    let db = shared_card_db().expect("card db");
    let mut runner = millikin_offer(db);
    assert_counted_draw_offer(runner.state(), -1);
    assert_eq!(offered_parts(&runner).0, IterationCount::Fixed(7));
    assert_eq!(runner.state().library_of(P0).len(), 7);
    let declare = ai_declare(runner.state());
    assert!(matches!(
        declare,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(6),
            ..
        }
    ));
    take_declared(&mut runner, declare);
    assert_eq!(runner.state().library_of(P0).len(), 1);
}

/// CR 111.10a + CR 602.2: Temur Sabertooth ("{1}{G}: You may return another creature you control
/// to its owner's hand. If you do, this creature gains indestructible until end of turn.") returns
/// Dockside Extortionist ("When this creature enters, create X Treasure tokens, where X is the
/// number of artifacts and enchantments your opponents control.") to be cast again; against six
/// Ornithopters each cycle makes six Treasures, more than the period spends, and the ones it nets
/// go unused, so it is offered.
#[test]
fn dockside_and_sabertooth_are_offered() {
    let Some(db) = shared_card_db() else { return };
    let runner = dockside_offered(db);
    let state = runner.state();
    assert!(is_offer(state), "{:?}", latest_verdict(state));
    assert_eq!(
        treasures(state),
        6,
        "reach: Dockside's entry made a Treasure per Ornithopter"
    );
    assert!(matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }));
}

/// CR 111.10a + CR 608.2d: each Dockside cycle nets two Treasures (six made, four spent), so a
/// take of n from the offer's six leaves 6 + 2n. CR 601.2h + CR 733.2a: which Treasures a payment
/// sacrifices is the payer's order on each repetition's frame, so the take batches and reaches
/// what performing every repetition reaches.
#[test]
fn a_dockside_take_nets_two_treasures_a_cycle() {
    let db = shared_card_db().expect("card db");
    let runner = dockside_offered(db);
    assert_eq!(treasures(runner.state()), 6, "reach: the offer's Treasures");
    for (count, left) in [(5, 16), (12, 30)] {
        let (state, counted) = take_both_ways(runner.state(), count);
        assert!(counted.applied > 0, "n={count}: {counted:?}");
        assert_eq!(treasures(&state), left, "n={count}");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "n={count}: {}",
            state.waiting_for.variant_name()
        );
    }
}

/// Temur Sabertooth, Dockside Extortionist and four lands against six Ornithopters, driven until
/// the Dockside period is offered.
fn dockside_offered(db: &CardDatabase) -> GameRunner {
    dockside_offered_with(&[], db).0
}

/// [`dockside_offered`] with each of `extra` on P0's battlefield, tapped as given; the extras.
fn dockside_offered_with(extra: &[(&str, bool)], db: &CardDatabase) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sabertooth = scenario.add_real_card(P0, "Temur Sabertooth", Zone::Battlefield, db);
    let dockside = scenario.add_real_card(P0, "Dockside Extortionist", Zone::Battlefield, db);
    for land in ["Forest", "Forest", "Mountain", "Mountain"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let extras: Vec<ObjectId> = extra
        .iter()
        .map(|(name, _)| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    for _ in 0..6 {
        scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for (id, (_, tapped)) in extras.iter().zip(extra) {
        runner
            .state_mut()
            .objects
            .get_mut(id)
            .expect("an extra")
            .tapped = *tapped;
    }
    let score = |action: &GameAction| {
        2 * names(&[dockside])(action)
            + i32::from(matches!(
                action,
                GameAction::DecideOptionalEffect { accept: true }
            ))
    };
    'cycles: for _ in 0..4 {
        for recast in [false, true] {
            if recast {
                cast(&mut runner, dockside, vec![], CastPaymentMode::Auto);
            } else {
                let index = ability(runner.state(), sabertooth, false);
                activate(&mut runner, sabertooth, index);
            }
            settle(&mut runner, &score);
            if is_offer(runner.state()) {
                break 'cycles;
            }
        }
    }
    (runner, extras)
}

/// Magda, Brazen Outlaw ("Other Dwarves you control get +1/+0. / Whenever a Dwarf you control
/// becomes tapped, create a Treasure token. ...") beside Universal Automaton (Changeling), Clock of
/// Omens ("Tap two untapped artifacts you control: Untap target artifact.") and Battered Golem
/// ("This creature doesn't untap during your untap step. / Whenever an artifact enters, you may
/// untap this creature."), whose "may" P0 has answered `golem` for the card; the board, the
/// Automaton, the Clock and the Golem.
fn magda_board(
    golem: AutoMayChoice,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Magda, Brazen Outlaw", Zone::Battlefield, db);
    let automaton = scenario.add_real_card(P0, "Universal Automaton", Zone::Battlefield, db);
    let clock = scenario.add_real_card(P0, "Clock of Omens", Zone::Battlefield, db);
    let battered = scenario.add_real_card(P0, "Battered Golem", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.loop_detection = LoopDetectionMode::Interactive;
    // CR 205.3m: the creature types the card pool holds, which Changeling makes the Automaton.
    state.all_creature_types = ["Berserker", "Dwarf", "Golem", "Shapeshifter"]
        .map(String::from)
        .to_vec();
    let printed_ref = state.objects[&battered]
        .printed_ref
        .clone()
        .expect("a printed card");
    state.set_may_trigger_auto_choice_selector(
        MayTriggerAutoChoiceSelector::SameCard {
            player: P0,
            printed_ref,
            printed_occurrence: 0,
        },
        golem,
    );
    (runner, automaton, clock, battered)
}

/// One activation of Clock of Omens tapping the Automaton and `other`, untapping the Automaton.
fn magda_cycle(runner: &mut GameRunner, (automaton, clock): (ObjectId, ObjectId), other: ObjectId) {
    let score = |action: &GameAction| 3 * names(&[automaton])(action) + names(&[other])(action);
    let index = activated_index(runner.state(), clock);
    activate(runner, clock, index);
    settle(runner, &score);
}

/// CR 602.2 + CR 733.2a: each activation of Clock of Omens taps Universal Automaton, the board's
/// only Dwarf, so Magda makes a Treasure, whose entry untaps Battered Golem; the period never
/// activates its Treasures, so it is offered.
#[test]
fn a_magda_period_growing_unused_treasures_is_offered() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, automaton, clock, battered) = magda_board(AutoMayChoice::Accept, db);
    let mut treasures_at = Vec::new();
    for _ in 0..2 {
        magda_cycle(&mut runner, (automaton, clock), battered);
        assert!(
            is_offer(runner.state()),
            "{:?}",
            latest_verdict(runner.state())
        );
        treasures_at.push(treasures(runner.state()));
        act(&mut runner, GameAction::DeclineShortcut);
        settle(&mut runner, &|_| 0);
    }
    assert_eq!(treasures_at, [1, 2], "reach: one Treasure a cycle");
}

/// CR 733.2a + CR 107.5 + CR 111.10a: each activation of Clock of Omens taps the Treasure the last
/// one made and Magda makes another; a tapped Treasure's "{T}, Sacrifice this token" cannot be
/// activated, so no later repetition does anything different and the period is offered.
#[test]
fn a_magda_period_tapping_its_treasures_is_offered() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, automaton, clock, battered) = magda_board(AutoMayChoice::Accept, db);
    magda_cycle(&mut runner, (automaton, clock), battered);
    assert!(
        is_offer(runner.state()),
        "reach: the untapped period is offered"
    );
    act(&mut runner, GameAction::DeclineShortcut);
    settle(&mut runner, &|_| 0);
    let state = runner.state();
    let untapped = tokens(state, P0)
        .into_iter()
        .find(|id| !state.objects[id].tapped)
        .expect("an untapped Treasure");
    magda_cycle(&mut runner, (automaton, clock), untapped);
    assert!(
        runner.state().objects[&untapped].tapped,
        "reach: the cycle tapped a Treasure"
    );
    assert!(
        is_offer(runner.state()),
        "{:?}",
        latest_verdict(runner.state())
    );
    let tapped = |state: &GameState| {
        (tokens(state, P0).into_iter())
            .filter(|id| state.objects[id].tapped)
            .count()
    };
    assert_eq!((treasures(runner.state()), tapped(runner.state())), (2, 1));
    take(&mut runner, 5);
    assert_eq!((treasures(runner.state()), tapped(runner.state())), (7, 6));
}

/// CR 603.5 + CR 118.3: with Battered Golem's "may" declined it stays tapped, so the next
/// activation of Clock of Omens cannot tap the same two artifacts and the period's own cost answer
/// cannot be given again.
#[test]
fn a_magda_period_declining_the_golem_does_not_recur() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, automaton, clock, battered) = magda_board(AutoMayChoice::Decline, db);
    magda_cycle(&mut runner, (automaton, clock), battered);
    let state = runner.state();
    assert!(
        state.objects[&battered].tapped,
        "reach: the Golem stays tapped"
    );
    assert!(!is_offer(state));
    assert_eq!(latest_verdict(state), Err(OfferRefusal::UnanswerablePrompt));
}

/// CR 733.2a: Resolve All proposes a shortcut over priority passes, not a game choice, so Altar of
/// the Brood's period resolved through it is the same period, and is offered alike for either
/// scope.
#[test]
fn an_altar_of_the_brood_period_resolved_all_is_offered() {
    let Some(db) = shared_card_db() else { return };
    for scope in [ResolveAllScope::Own, ResolveAllScope::Shared] {
        let (mut runner, altar, gravecrawler) = altar_board(Some("Altar of the Brood"), db);
        let score = |action: &GameAction| {
            2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
        };
        let library = runner.state().players[1].library.len();
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        act(
            &mut runner,
            GameAction::BeginResolveAll {
                max_resolutions: 10,
                scope,
            },
        );
        if scope == ResolveAllScope::Shared {
            let WaitingFor::ResolveAllConsent { epoch, .. } = runner.state().waiting_for else {
                panic!(
                    "a shared Resolve All asks P1: {:?}",
                    runner.state().waiting_for
                );
            };
            act(
                &mut runner,
                GameAction::RespondResolveAllConsent {
                    epoch,
                    decision: ResolveAllConsentDecision::Grant,
                },
            );
        }
        settle(&mut runner, &score);
        if !is_offer(runner.state()) {
            let index = ability(runner.state(), altar, true);
            activate(&mut runner, altar, index);
            settle(&mut runner, &score);
        }
        let state = runner.state();
        let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
            panic!("{scope:?}: {:?}", latest_verdict(state));
        };
        assert_eq!(
            state.players[1].library.len(),
            library - 1,
            "{scope:?}: reach"
        );
        assert_eq!(
            certificate.unbounded,
            [ResourceAxis::LibraryDelta(P1), ResourceAxis::Casts],
            "{scope:?}"
        );
        assert!(
            matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
            "{scope:?}"
        );
    }
}

/// The offer standing on `runner`, as its schema's published count and the certificate's.
fn offered_parts(runner: &GameRunner) -> (IterationCount, u32, LoopCertificate) {
    let WaitingFor::LoopShortcut {
        schema,
        certificate,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("an offer, got {:?}", runner.state().waiting_for);
    };
    (
        schema.iteration_count.clone(),
        schema.deliverable_capacity,
        certificate.clone(),
    )
}

/// CR 104.2a + CR 704.5a + CR 733.2a: with P1 at 2, the Altar–Zulaport period's second replayed
/// repetition ends the game with P0 the winner, so the counting replay counts it and the take
/// ends the game there.
#[test]
fn a_period_whose_replay_ends_the_game_for_its_holder_is_counted() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board_at("Zulaport Cutthroat", &[20, 3], db);
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    let index = ability(runner.state(), altar, true);
    activate(&mut runner, altar, index);
    settle(&mut runner, &score);
    assert_eq!(lives(runner.state()), [21, 2]);
    let (count, _, certificate) = offered_parts(&runner);
    assert_eq!(count, IterationCount::Fixed(2));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut {
            predicted_winner: Some(P0),
            ..
        }
    ));
    assert_eq!(certificate.win_kind, Some(WinKind::LethalDamage));
    assert_eq!(certificate.win_kind_at, Some(2));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::LoopShortcut { .. }
    ));
    let events = take_recorded(runner.state_mut(), 2).events;
    assert_eq!(markers(&events).len(), 2);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver {
            winner: Some(P0),
            ..
        }
    ));
}

/// CR 121.1 + CR 704.5b + CR 733.2a: a period that grows a Food and draws P0 a card each
/// repetition has no CR 704 threshold but its own library, so it is offered at the draws that
/// library holds; milling two first (Liliana the Repentant) leaves a third of them.
#[test]
fn a_drawing_advantage_period_is_offered_at_its_library() {
    let Some(db) = shared_card_db() else { return };
    for (payoff, per_repetition) in [("Samwise Gamgee", 1), ("Liliana the Repentant", 3)] {
        let (mut runner, altar, gravecrawler) = altar_board(Some(payoff), db);
        place(runner.state_mut(), P0, "Moldervine Reclamation", db);
        drive_altar_offers(&mut runner, (altar, gravecrawler), 3, |_| false);
        let library = runner.state().players[0].library.len() as u32;
        let (count, _, _) = offered_parts(&runner);
        assert_eq!(
            count,
            IterationCount::Fixed(library / per_repetition),
            "{payoff}: library {library}"
        );
    }
}

/// CR 119.3: Spike Feeder ("Remove a +1/+1 counter from this creature: You gain 2 life.") beside
/// Archangel of Thune ("Whenever you gain life, put a +1/+1 counter on each creature you
/// control.") gains P0 2 life a repetition, so an offer near the largest life total the engine
/// represents is held to the repetitions that stay representable, and its take completes.
#[test]
fn a_life_gaining_period_is_offered_within_the_representable_life_total() {
    let Some(db) = shared_card_db() else { return };
    let offered_at = |life: i32| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.loop_detection = LoopDetectionMode::Interactive;
        state.players[0].life = life;
        state
            .objects
            .get_mut(&feeder)
            .expect("Spike Feeder")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);
        let index = runner.state().objects[&feeder]
            .abilities
            .iter()
            .position(|a| {
                a.kind == AbilityKind::Activated && matches!(*a.effect, Effect::GainLife { .. })
            })
            .expect("Spike Feeder's life gain");
        for _ in 0..8 {
            activate(&mut runner, feeder, index);
            settle(&mut runner, &|_| 0);
            if is_offer(runner.state()) {
                return runner;
            }
        }
        panic!("reach: the period is offered");
    };
    let headroom = 200;
    let mut runner = offered_at(i32::MAX - headroom);
    let life = runner.state().players[0].life;
    let (_, capacity, _) = offered_parts(&runner);
    assert_eq!(capacity, ((i32::MAX - life) / 2) as u32);
    take_recorded(runner.state_mut(), capacity);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().players[0].life, life + 2 * capacity as i32);

    let (_, uncapped, _) = offered_parts(&offered_at(20));
    assert!(uncapped > capacity, "{uncapped}");
}

/// CR 119.3 + CR 733.2a: Aetherflux Reservoir ("Whenever you cast a spell, you gain 1 life for each
/// spell you've cast this turn.") beside Phyrexian Altar, Gravecrawler and Genesis Chamber gains P0
/// one more life each repetition than the last, so an offer near the largest life total the engine
/// represents is held to the repetitions whose running gain stays representable, and its take
/// completes.
#[test]
fn a_life_series_period_is_offered_within_the_representable_life_total() {
    let db = shared_card_db().expect("card db");
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    for payoff in ["Genesis Chamber", "Aetherflux Reservoir"] {
        place(runner.state_mut(), P0, payoff, db);
    }
    runner.state_mut().players[0].life = i32::MAX - 400;
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for _ in 0..4 {
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    let life = runner.state().players[0].life;
    assert_eq!(i32::MAX - life, 399, "reach: the offer frame's headroom");
    let (_, capacity, _) = offered_parts(&runner);
    assert_eq!(capacity, 26);

    let mut over = GameRunner::from_state(runner.state().clone());
    act(
        &mut over,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(27),
            template: None,
        },
    );
    assert!(
        !matches!(
            over.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ),
        "a count past the representable life total is refused at the declaration"
    );
    take_recorded(runner.state_mut(), capacity);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().players[0].life, life + 377);
}

/// The capacity the board `make` builds is offered at, and the performances' batch counts on the
/// way to the offer.
fn counted_capacity(
    make: &dyn Fn(LoopDetectionMode) -> HandBoard,
) -> (u32, engine::game::perf_counters::PeriodBatchCounters) {
    let before = engine::game::perf_counters::period_batch_counters();
    let offered = offered_board(make);
    let WaitingFor::LoopShortcut { schema, .. } = &offered.waiting_for else {
        unreachable!("offered_board")
    };
    (
        schema.deliverable_capacity,
        engine::game::perf_counters::period_batch_counters().since(before),
    )
}

/// The board `make` builds, played with detection on to its first offer.
fn offered_board(make: &dyn Fn(LoopDetectionMode) -> HandBoard) -> GameState {
    let mut board = make(LoopDetectionMode::Interactive);
    for _ in 0..2000 {
        if is_offer(board.runner.state()) {
            break;
        }
        (board.step)(&mut board.runner).expect("the board's next action");
    }
    assert!(
        is_offer(board.runner.state()),
        "not offered: {:?}",
        board.runner.state().waiting_for
    );
    board.runner.state().clone()
}

fn gollum_board() -> (GameScenario, ObjectId, ObjectId) {
    use engine::types::mana::parse_mtgjson_mana_cost;
    let db = shared_card_db().expect("card db");
    let stalker_db = CardDatabase::from_mtgjson(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/player_damage/gollum.json"),
    )
    .unwrap();
    let mut board = GameScenario::new_n_player(3, 331);
    board.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        board.with_life(player, 20);
        board.with_library_top(player, &["Island"; 6]);
    }
    let stalker = board.add_real_card(
        P0,
        "Gollum, Obsessed Stalker",
        Zone::Battlefield,
        &stalker_db,
    );
    for _ in 0..2 {
        board.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let gain = board
        .add_spell_to_hand_from_oracle(P0, "Sacred Nectar", false, "You gain 4 life.")
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id();
    (board, stalker, gain)
}

fn gollum_after_combat(board: GameScenario, stalker: ObjectId) -> GameRunner {
    let mut runner = board.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for _ in 0..40 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .declare_attackers(&[(stalker, AttackTarget::Player(P2))])
                    .unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            ref prompt => panic!("unexpected combat prompt: {prompt:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert_eq!(runner.life(P2), 19);
    assert_eq!(runner.state().player_damage_history.len(), 1);
    let combat = &runner.state().player_damage_history[0];
    assert_eq!(
        (combat.source_id, combat.recipient, combat.is_combat()),
        (stalker, P2, true)
    );

    runner
}

fn assert_gollum_payoff(taken: GameState, stalker: ObjectId, gain: ObjectId) {
    let mut runner = GameRunner::from_state(taken);
    let before = (runner.life(P0), runner.life(P1), runner.life(P2));
    runner.cast(gain).resolve();
    assert_eq!(runner.life(P0), before.0 + 4);
    runner.advance_to_end_step();
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == stalker));
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!((runner.life(P1), runner.life(P2)), (before.1, before.2 - 4));
}

/// CR 702.79a + CR 400.7 + CR 733.2c: Vizier prevents the persist counter.
/// Each returned Redcap deals damage as a new object, including in applied laps.
#[test]
fn redcap_take_records_each_returned_damage_source() {
    let db = shared_card_db().expect("card db");
    let (mut board, stalker, gain) = gollum_board();
    let altar = board.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let redcap = board.add_real_card(P0, "Murderous Redcap", Zone::Battlefield, db);
    board.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
    let mut runner = gollum_after_combat(board, stalker);
    let index = ability(runner.state(), altar, true);
    let score = |action: &GameAction| match action {
        GameAction::ChooseTarget { target } => i32::from(*target == Some(TargetRef::Player(P1))),
        _ => names(&[redcap])(action) + chooses_color(ManaType::Black)(action),
    };
    for _ in 0..2 {
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
    }
    let offer = runner.state();
    assert!(
        is_offer(offer),
        "{:?}, {:?}",
        offer.waiting_for,
        latest_verdict(offer)
    );
    assert_eq!(offer.players[1].life, 18);
    assert_eq!(offer.player_damage_history.len(), 2);
    assert_eq!(stated_until(offer), Some(9));
    let (taken, batch) = take_both_ways(offer, 6);
    assert!(batch.applied > 0, "{batch:?}");
    assert_eq!(taken.players[1].life, offer.players[1].life - 12);
    assert_eq!(
        taken.player_damage_history.len(),
        offer.player_damage_history.len() + 6
    );
    let mut incarnations = std::collections::BTreeSet::new();
    for entry in taken.player_damage_history.iter().skip(1) {
        assert_eq!(
            (entry.source_id, entry.recipient, entry.is_combat()),
            (redcap, P1, false)
        );
        assert_eq!(entry.source_name, "Murderous Redcap");
        assert_eq!(entry.source_core_types, [CoreType::Creature]);
        assert!(incarnations.insert(entry.source_incarnation.expect("returned Redcap")));
    }
    let mut resumed = GameRunner::from_state(taken);
    settle(&mut resumed, &score);
    assert!(
        resumed.state().stack.is_empty(),
        "{:?}",
        resumed.state().waiting_for
    );
    assert_eq!(resumed.life(P1), 4);
    assert_gollum_payoff(resumed.state().clone(), stalker, gain);
}

/// CR 733.2c + CR 608.2i: the take repeats a noncombat hit. Its first
/// occurrence already wrote the fact. The earlier combat hit must survive.
#[test]
fn ballista_take_preserves_gollums_combat_recipient() {
    let db = shared_card_db().expect("card db");
    let (mut board, stalker, gain) = gollum_board();
    let ballista = board.add_real_card(P0, "Walking Ballista", Zone::Battlefield, db);
    board.with_counter(ballista, CounterType::Plus1Plus1, 8);
    let mut runner = gollum_after_combat(board, stalker);
    let combat = runner.state().player_damage_history[0].clone();
    let index = ping_ability(runner.state(), ballista);
    let made = std::cell::Cell::new(0);
    in_step_activation(&mut runner, ballista, index, &made);
    let offer = runner.state();
    let WaitingFor::LoopShortcut { schema, .. } = &offer.waiting_for else {
        panic!(
            "expected the offer after one ping, got {:?}",
            offer.waiting_for
        );
    };
    assert_eq!(schema.deliverable_capacity, 7);
    assert_eq!(offer.players[1].life, 19);
    let (taken, batch) = take_both_ways(offer, 5);
    assert!(batch.applied > 0, "{batch:?}");
    assert_eq!(taken.players[1].life, 14);
    assert_eq!(taken.players[2].life, 19);
    assert_eq!(taken.damage_dealt_this_turn.len(), 7);
    for (i, row) in taken.damage_dealt_this_turn.iter().enumerate() {
        let (source, target) = if i == 0 {
            (stalker, P2)
        } else {
            (ballista, P1)
        };
        assert_eq!(
            (row.source_id, &row.target, row.is_combat, row.amount),
            (source, &TargetRef::Player(target), i == 0, 1)
        );
    }
    assert_eq!(taken.player_damage_history.len(), 2);
    assert_eq!(taken.player_damage_history[0], combat);
    let ping = &taken.player_damage_history[1];
    assert_eq!(
        (ping.source_id, ping.recipient, ping.is_combat()),
        (ballista, P1, false)
    );

    assert_gollum_payoff(taken, stalker, gain);
}

/// CR 118.3 + CR 122.1 + CR 733.2a: the counting replay counts what its repetitions performed one
/// by one count. Walking Ballista ("Remove a +1/+1 counter from this creature: It deals 1 damage to
/// any target.") with eight counters is offered the seven pings its counters still pay for, its
/// certified stretch applied up to the repetition that cannot pay. The Angel's Grace period's
/// offers, one counted from its slid window, and the count its take delivers are the same either
/// way.
#[test]
fn a_counted_period_counts_what_its_repetitions_reach() {
    let ballista = in_step_hand("Walking Ballista", 8, &[], (20, 20), ping_ability);
    let (batched, batch) = counted_capacity(&ballista);
    let (performed, every) = {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        counted_capacity(&ballista)
    };
    assert_eq!((batched, performed), (7, 7));
    assert!(batch.applied > 0, "{batch:?}");
    assert_eq!(every.applied, 0, "{every:?}");

    let db = shared_card_db().expect("card db");
    let delivered = |takes: &[engine::game::perf_counters::TakeCostRecord]| {
        takes
            .iter()
            .map(|take| {
                (
                    take.count,
                    take.delivered,
                    take.cycles.len() + take.applied as usize,
                )
            })
            .collect::<Vec<_>>()
    };
    for take_first in [false, true] {
        let before = engine::game::perf_counters::period_batch_counters();
        let (offers, takes) = floor_offers(db, take_first);
        let batch = engine::game::perf_counters::period_batch_counters().since(before);
        let (performed_offers, performed_takes) = {
            let _every = engine::game::period_batch::PerformEveryRepetition::enter();
            floor_offers(db, take_first)
        };
        assert_eq!(offers[0], (4, Some(1000), IterationCount::Fixed(1000)));
        assert_eq!(offers, performed_offers, "take first: {take_first}");
        // CR 733.1b: the counting replay closes its certified stretch; only a take applies one.
        assert_eq!(
            batch.applied > 0,
            take_first,
            "take first: {take_first}: {batch:?}"
        );
        assert_eq!(delivered(&takes), delivered(&performed_takes));
        assert_eq!(
            delivered(&takes),
            if take_first {
                vec![(1000, 1000, 1000)]
            } else {
                vec![]
            }
        );
    }
}

/// CR 613.1: Spike Feeder ("Remove a +1/+1 counter from this creature: You gain 2 life.") beside
/// Archangel of Thune ("Whenever you gain life, put a +1/+1 counter on each creature you
/// control."). Each taken repetition's journal slice, re-applied from its start with layers
/// settled at its recorded settle points, reproduces its counter records.
#[test]
fn spike_thune_slice_reapplies_its_counter_records() {
    use engine::analysis::repetition_delta::{repetition_state_diff, slice_between};
    use engine::types::resolved_commands::{
        ResolvedObjectCounterEdit, ResolvedRulesCommand, ResolvedRulesJournal,
    };
    let db = shared_card_db().expect("the checked-in fixture holds both cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    runner
        .state_mut()
        .objects
        .get_mut(&feeder)
        .expect("Spike Feeder")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 2);
    let index = runner.state().objects[&feeder]
        .abilities
        .iter()
        .position(|a| {
            a.kind == AbilityKind::Activated && matches!(*a.effect, Effect::GainLife { .. })
        })
        .expect("Spike Feeder's life gain");
    for _ in 0..8 {
        if is_offer(runner.state()) {
            break;
        }
        activate(&mut runner, feeder, index);
        settle(&mut runner, &|_| 0);
    }
    assert!(is_offer(runner.state()), "reach: the period is offered");
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    let _every = engine::game::period_batch::PerformEveryRepetition::enter();
    take_recorded(runner.state_mut(), 4);
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(captures.len(), 4);

    for capture in &captures {
        let slice = slice_between(&capture.start, &capture.end).expect("one turn");
        assert!(slice.entries.iter().any(|entry| matches!(&entry.command,
            Some(ResolvedRulesCommand::ObjectCounter(command))
                if matches!(command.edit, ResolvedObjectCounterEdit::Add { .. }))));
        assert!(!slice.settles.is_empty(), "the repetition settled layers");
        let mut applied = capture.start.clone();
        assert_eq!(
            engine::game::period_batch::apply_slice(&mut applied, &slice),
            Ok(())
        );
        let reloaded: ResolvedRulesJournal = serde_json::from_value(
            serde_json::to_value(&applied.resolved_rules_journal).expect("serializes"),
        )
        .expect("the applied journal validates");
        assert_eq!(reloaded, applied.resolved_rules_journal);
        let differing: BTreeSet<String> = repetition_state_diff(&applied, &capture.end)
            .iter()
            .map(ToString::to_string)
            .collect();
        // Allocator marks are set by the caller that measured their strides.
        assert_eq!(differing, BTreeSet::from(["next_object_id".to_string()]));
    }

    // CR 733.2a: the delta certified over the first three starts reaches the fourth.
    let s: Vec<&GameState> = captures.iter().map(|capture| &capture.start).collect();
    let delta =
        engine::analysis::repetition_delta::certify([s[0], s[1], s[2]], GameState::clone, P0)
            .expect("certified");
    assert_eq!(delta.settles(), engine::game::period_batch::Settles::AtEnd);
    let mut applied = s[2].clone();
    assert_eq!(
        engine::game::period_batch::apply(&mut applied, &delta, 1),
        Ok(())
    );
    assert!(repetition_state_diff(&applied, s[3]).is_empty());
}

/// CR 603.2 + CR 733.2a: the loop's first gain makes Attended Healer's one Cat before the
/// offer; ten more gains in the same turn make none.
#[test]
fn a_spike_feeder_period_with_attended_healer_is_offered_and_keeps_one_cat() {
    let mut state = spike_feeder_offer(20, &[(P0, "Archangel of Thune"), (P0, "Attended Healer")]);
    let before = tokens(&state, P0);
    assert_eq!(before.len(), 1);
    assert_eq!(state.objects[&before[0]].name, "Cat");
    let life = state.players[0].life;
    take_recorded(&mut state, 10);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[0].life, life + 20);
    assert_eq!(tokens(&state, P0), before);
}

/// P0's Spike Feeder ("Remove a +1/+1 counter from this creature: You gain 2 life.") with two
/// counters beside `with`, P1 at `p1_life`, its life gain activated until the period is offered.
fn spike_feeder_offer(p1_life: i32, with: &[(PlayerId, &str)]) -> GameState {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, p1_life);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    for &(seat, name) in with {
        scenario.add_real_card(seat, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    runner
        .state_mut()
        .objects
        .get_mut(&feeder)
        .expect("Spike Feeder")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 2);
    let index = runner.state().objects[&feeder]
        .abilities
        .iter()
        .position(|a| {
            a.kind == AbilityKind::Activated && matches!(*a.effect, Effect::GainLife { .. })
        })
        .expect("Spike Feeder's life gain");
    for _ in 0..8 {
        if is_offer(runner.state()) {
            break;
        }
        activate(&mut runner, feeder, index);
        settle(&mut runner, &|_| 0);
    }
    assert!(is_offer(runner.state()), "reach: the period is offered");
    runner.state().clone()
}

/// The starts of three repetitions performed from `offer`, and the settle verdict of the delta
/// certified over them.
fn measured_settles(offer: &GameState) -> (Vec<GameState>, engine::game::period_batch::Settles) {
    let mut state = offer.clone();
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        take_recorded(&mut state, 3);
    }
    let starts: Vec<GameState> = engine::game::perf_counters::take_repetition_captures()
        .into_iter()
        .map(|capture| capture.start)
        .collect();
    assert_eq!(starts.len(), 3);
    let delta = engine::analysis::repetition_delta::certify(
        [&starts[0], &starts[1], &starts[2]],
        GameState::clone,
        P0,
    )
    .expect("certified");
    let settles = delta.settles();
    (starts, settles)
}

/// The take of `n` from `offer` with the period batch counters it moved, asserting that it and
/// the take performing every repetition each delivered all `n` repetitions and reach one state.
fn take_both_ways(
    offer: &GameState,
    n: u32,
) -> (GameState, engine::game::perf_counters::PeriodBatchCounters) {
    use engine::analysis::repetition_delta::repetition_state_diff;
    let leg = |every: bool| {
        let mut state = offer.clone();
        let takes = engine::game::perf_counters::take_cost_records().len();
        let counted = engine::game::perf_counters::period_batch_counters();
        {
            let _every = every.then(engine::game::period_batch::PerformEveryRepetition::enter);
            take_recorded(&mut state, n);
        }
        let counted = engine::game::perf_counters::period_batch_counters().since(counted);
        let delivered: Vec<_> = engine::game::perf_counters::take_cost_records()
            .split_off(takes)
            .iter()
            .map(|take| {
                (
                    take.count,
                    take.delivered,
                    take.cycles.len() as u32 + take.applied,
                )
            })
            .collect();
        // CR 733.2c: the game advances with every choice of the proposal taken.
        assert_eq!(
            delivered,
            [(n, n, n)],
            "take of {n}, every repetition: {every}"
        );
        (state, counted)
    };
    let (normal, counted) = leg(false);
    let (performed, _) = leg(true);
    assert_eq!(
        repetition_state_diff(&normal, &performed),
        vec![],
        "take of {n}"
    );
    (normal, counted)
}

fn battlefield_id(state: &GameState, name: &str) -> ObjectId {
    state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == name)
        .unwrap_or_else(|| panic!("{name} is on the battlefield"))
}

/// CR 613.1 + CR 119.3: Spike Feeder with two counters beside Archangel of Thune ("Whenever you
/// gain life, put a +1/+1 counter on each creature you control."). Each repetition's counter
/// records copy power its own counters raised, so its applied stretches settle at each point and
/// reach what performing every repetition reaches.
#[test]
fn a_stretch_whose_counter_records_read_layered_values_settles_at_each_point() {
    let offer = spike_feeder_offer(20, &[(P0, "Archangel of Thune")]);
    let thune = battlefield_id(&offer, "Archangel of Thune");
    let feeder = battlefield_id(&offer, "Spike Feeder");
    let plus = |state: &GameState, id: ObjectId| {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    for n in [6u32, 12, 30] {
        let (taken, counted) = take_both_ways(&offer, n);
        assert!(counted.applied > 0, "take of {n}");
        assert_eq!(taken.players[0].life, offer.players[0].life + 2 * n as i32);
        assert_eq!(plus(&taken, thune), plus(&offer, thune) + n);
        assert_eq!(plus(&taken, feeder), 2);
    }
}

/// CR 613.1 + CR 613.4a + CR 613.4c: Heliod, Sun-Crowned ("Whenever you gain life, put a +1/+1
/// counter on target creature or enchantment you control.") aimed at Malignus ("Malignus's power
/// and toughness are each equal to half the highest life total among your opponents, rounded
/// up.") in Sanguine Bond and Exquisite Blood's loop, started by Bottle Gnomes ("Sacrifice this
/// creature: You gain 3 life."). Malignus's power can hold over the measured pair and move on a
/// later repetition, so the stretch settles at each point. Malignus under P1 beside Spike Feeder
/// takes no counter, so that stretch settles at its end.
#[test]
fn a_counter_recipient_with_a_dynamic_quantity_keeps_every_settle() {
    use engine::game::period_batch::Settles;
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let heliod_offer = |p1_life: i32| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, p1_life);
        for name in ["Sanguine Bond", "Exquisite Blood", "Heliod, Sun-Crowned"] {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let malignus = scenario.add_real_card(P0, "Malignus", Zone::Battlefield, db);
        let gnomes = scenario.add_real_card(P0, "Bottle Gnomes", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let index = runner.state().objects[&gnomes]
            .abilities
            .iter()
            .position(|a| {
                a.kind == AbilityKind::Activated && matches!(*a.effect, Effect::GainLife { .. })
            })
            .expect("Bottle Gnomes' life gain");
        activate(&mut runner, gnomes, index);
        settle(&mut runner, &names(&[malignus]));
        assert!(is_offer(runner.state()), "reach: the period is offered");
        (runner.state().clone(), malignus)
    };

    let (offer, malignus) = heliod_offer(401);
    let (starts, settles) = measured_settles(&offer);
    let measured = engine::analysis::repetition_delta::slice_between(&starts[0], &starts[1])
        .expect("one turn");
    assert!(!measured.settles.is_empty());
    assert_eq!(
        starts[1]
            .counter_added_this_turn
            .entries()
            .last()
            .map(|entry| entry.record.object_id),
        Some(malignus)
    );
    assert_eq!(
        starts[0].objects[&malignus].power(Reader::Outside),
        starts[1].objects[&malignus].power(Reader::Outside)
    );
    assert_eq!(settles, Settles::AtEachPoint);
    let (offer, _) = heliod_offer(400);
    let (_, counted) = take_both_ways(&offer, 20);
    assert!(counted.applied > 0);

    let offer = spike_feeder_offer(
        400,
        &[
            (P0, "Sanguine Bond"),
            (P0, "Exquisite Blood"),
            (P1, "Malignus"),
        ],
    );
    let malignus = battlefield_id(&offer, "Malignus");
    assert_eq!(measured_settles(&offer).1, Settles::AtEnd);
    let settled = [20u32, 60].map(|n| {
        let (taken, counted) = take_both_ways(&offer, n);
        assert!(counted.applied > 0, "take of {n}");
        assert_ne!(
            taken.objects[&malignus].power(Reader::Outside),
            offer.objects[&malignus].power(Reader::Outside)
        );
        counted.settled
    });
    assert_eq!(settled[0], settled[1]);
}

/// CR 701.44a + CR 701.44b + CR 603.2: Viscera Seer ("Sacrifice a creature: Scry 1.") sacrifices
/// Kitchen Finks ("When this creature enters, you gain 2 life. Persist"), which returns with no
/// -1/-1 counter under Vizier of Remedies ("…that many -1/-1 counters minus one are put on it
/// instead."; CR 702.79a). Path of Discovery ("Whenever a creature you control enters, it
/// explores.") and Topography Tracker ("If a creature you control would explore, instead it
/// explores, then it explores again.") make two explores, and Wildgrowth Walker ("Whenever a
/// creature you control explores, put a +1/+1 counter on this creature and you gain 3 life.")
/// triggers on each, so the first explore's trigger exists before the second explore's choice
/// pauses. Altar of the Brood ("Whenever another permanent you control enters, each opponent mills
/// a card.") mills P1 one card each return.
#[test]
fn an_observer_of_an_explore_before_a_paused_explore_triggers_in_every_repetition() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for name in [
        "Vizier of Remedies",
        "Topography Tracker",
        "Altar of the Brood",
    ] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    scenario.add_enchantment_from_oracle(
        P0,
        "Path of Discovery",
        "Whenever a creature you control enters, it explores.",
    );
    let seer = scenario.add_real_card(P0, "Viscera Seer", Zone::Battlefield, db);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    let walker = scenario.add_real_card(P0, "Wildgrowth Walker", Zone::Battlefield, db);
    for _ in 0..10 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    }
    for _ in 0..60 {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let index = activated_index(runner.state(), seer);
    let sacrifices_finks_keeps_reveals = |action: &GameAction| {
        names(&[finks])(action)
            + i32::from(matches!(action, GameAction::SelectCards { cards } if !cards.is_empty()))
    };
    for _ in 0..6 {
        if is_offer(runner.state()) {
            break;
        }
        activate(&mut runner, seer, index);
        settle(&mut runner, &sacrifices_finks_keeps_reveals);
    }
    assert!(is_offer(runner.state()), "reach: the period is offered");
    let offer = runner.state().clone();
    let plus = |state: &GameState| {
        state.objects[&walker]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    let (taken, counted) = take_both_ways(&offer, 12);
    assert!(counted.applied > 0, "{counted:?}");
    assert_eq!(taken.players[0].life, offer.players[0].life + 8 * 12);
    assert_eq!(plus(&taken), plus(&offer) + 2 * 12);
    assert_eq!(
        taken.players[1].library.len(),
        offer.players[1].library.len() - 12
    );
}

/// CR 701.17a + CR 701.17b + CR 121.1: beside Altar of the Brood and Moldervine Reclamation the
/// period mills P1 one card and draws P0 one, so its preview mills P1 no more than its library
/// holds, states P0's draws, and its certificate names no decking win; with P1's library as long
/// as P0's, the take performs every repetition offered.
#[test]
fn a_moldervine_altar_of_the_brood_period_previews_its_mills_and_draws() {
    let Some(db) = shared_card_db() else { return };
    for p1_library in [3, 10] {
        let (mut runner, altar, gravecrawler) = altar_board(Some("Altar of the Brood"), db);
        let state = runner.state_mut();
        place(state, P0, "Moldervine Reclamation", db);
        let cut: Vec<ObjectId> = state.players[1]
            .library
            .iter()
            .skip(p1_library)
            .copied()
            .collect();
        for id in cut {
            remove_from_zone(state, id, Zone::Library, P1);
            state.objects.remove(&id);
        }
        drive_altar_offers(&mut runner, (altar, gravecrawler), 1, |_| false);
        let offered = runner.state().clone();
        let p1_held = i32::try_from(offered.players[1].library.len()).expect("small");
        let (count, _, certificate) = offered_parts(&runner);
        assert_ne!(certificate.win_kind, Some(WinKind::Decking), "{p1_library}");
        let IterationCount::Fixed(n) = count else {
            panic!("a fixed count");
        };
        let (_, view) = published_to_p0(&offered);
        let Some(InteractionOpportunityResponse::Schema {
            spec: InteractionResponseSpec::Shortcut { preview, .. },
            ..
        }) = view.opportunities.first().map(|o| &o.response)
        else {
            panic!("no shortcut opportunity");
        };
        let element = preview
            .iter()
            .find(|element| element.count == n)
            .expect("the suggested count is previewed");
        let amount = |family, seat: PlayerId| {
            element
                .entries
                .iter()
                .find(|entry| entry.family == family && entry.player == Some(seat.0))
                .map(|entry| entry.amount)
        };
        assert_eq!(
            amount(InteractionShortcutPreviewFamily::Mill, P1),
            Some(-(n as i32).min(p1_held)),
            "{p1_library}"
        );
        assert_eq!(
            amount(InteractionShortcutPreviewFamily::Cards, P0),
            Some(n as i32),
            "{p1_library}"
        );
        if p1_library == 10 {
            let events = take_recorded(runner.state_mut(), n).events;
            assert_eq!(markers(&events).last(), Some(&(P0, n)), "{p1_library}");
        }
    }
}

/// P0's precombat main with Time Sieve ("{T}, Sacrifice five artifacts: Take an extra turn after
/// this one.") and six Islands on P0's battlefield, Thopter Assembly ("At the beginning of your
/// upkeep, if you control no Thopters other than this creature, return this creature to its owner's
/// hand and create five 1/1 colorless Thopter artifact creature tokens with flying.") in hand,
/// `library` Islands in P0's library and `stage` applied; the runner, the Sieve and the Assembly.
fn sieve_board(
    library: usize,
    stage: impl FnOnce(&mut GameScenario),
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Real Islands: a card still in the library is face down to its holder (CR 401.2).
    for _ in 0..library {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    scenario.with_library_top(P1, &["Island"; 25]);
    let sieve = scenario.add_real_card(P0, "Time Sieve", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let assembly = scenario.add_real_card(P0, "Thopter Assembly", Zone::Hand, db);
    stage(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    (runner, sieve, assembly)
}

/// Drives the Time Sieve board until turn `last` ends, casting Thopter Assembly and sacrificing
/// its Thopters to the Sieve each main phase, discarding an Island at cleanup and declining every
/// offer; each offer's turn and count, and each of P0's precombat-main windows (an offered one as
/// its offer stands).
fn sieve_windows(
    (mut runner, sieve, assembly): (GameRunner, ObjectId, ObjectId),
    last: u32,
) -> (Vec<(u32, u32)>, Vec<GameState>) {
    let (mut offers, mut windows) = (Vec::new(), Vec::<GameState>::new());
    for _ in 0..40_000 {
        let state = runner.state();
        if state.turn_number > last || matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return (offers, windows);
        }
        if is_offer(state) {
            assert_eq!(state.phase, Phase::PreCombatMain, "{}", state.turn_number);
            offers.push((state.turn_number, fixed(&offer_of(state).1)));
            windows.push(state.clone());
            act(&mut runner, GameAction::DeclineShortcut);
            continue;
        }
        let priority = matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
            && state.stack.is_empty();
        let main = priority && state.active_player == P0 && state.phase == Phase::PreCombatMain;
        if main
            && windows
                .last()
                .is_none_or(|window| window.turn_number != state.turn_number)
        {
            windows.push(state.clone());
        }
        let untapped_islands = state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].name == "Island" && !state.objects[id].tapped)
            .count();
        let thopters = state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].is_token)
            .count();
        let action = match &state.waiting_for {
            _ if main && state.players[0].hand.contains(&assembly) && untapped_islands >= 6 => {
                GameAction::CastSpell {
                    object_id: assembly,
                    card_id: state.objects[&assembly].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                }
            }
            _ if main && thopters >= 5 && !state.objects[&sieve].tapped => {
                GameAction::ActivateAbility {
                    source_id: sieve,
                    ability_index: ability(state, sieve, false),
                    payment_mode: CastPaymentMode::Auto,
                }
            }
            WaitingFor::PayCost { choices, count, .. } => GameAction::SelectCards {
                cards: choices
                    .iter()
                    .copied()
                    .filter(|id| state.objects[id].is_token)
                    .take(*count)
                    .collect(),
            },
            WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
                cards: cards
                    .iter()
                    .copied()
                    .filter(|id| state.objects[id].name == "Island")
                    .take(*count)
                    .collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        act(&mut runner, action);
    }
    panic!("the Time Sieve drive did not end");
}

/// The window of turn `turn` among `windows`.
fn window_of(windows: &[GameState], turn: u32) -> &GameState {
    windows
        .iter()
        .find(|window| window.turn_number == turn)
        .unwrap_or_else(|| panic!("no window at turn {turn}"))
}

/// CR 500.7 + CR 514.1 + CR 733.2a: the Sieve's extra-turn period repeats its whole turn, casting
/// Thopter Assembly and sacrificing its Thopters, and is offered at the next turn's precombat
/// main, counted to its caster's library because each cleanup discard is a published decision.
/// The first window holds 23 cards in the library, and each declined window is one draw nearer.
#[test]
fn a_time_sieve_thopter_assembly_period_is_offered_its_library_term() {
    let Some(db) = shared_card_db() else { return };
    let board = sieve_board(25, |_| {}, db);
    let start = board.0.state().turn_number;
    let (offers, windows) = sieve_windows(board, start + 12);
    assert_eq!(
        offers,
        (3..=12)
            .map(|turn| (start + turn, 26 - turn))
            .collect::<Vec<_>>()
    );
    let first = window_of(&windows, start + 3);
    let after = taken(first, 23);
    assert_eq!(
        (after.turn_number, library_term(&after)),
        (first.turn_number + 23, 0)
    );
}

/// The count offered at the first window whose span records a cleanup discard, with that window,
/// and the count offered at the drive's first window.
fn first_discard_offer(
    library: usize,
    stage: impl FnOnce(&mut GameScenario),
    db: &CardDatabase,
) -> (Option<u32>, GameState, u32) {
    let board = sieve_board(library, stage, db);
    let start = board.0.state().turn_number;
    let (offers, windows) = sieve_windows(board, start + 10);
    let &(turn, first) = offers.first().expect("reach: the first window is offered");
    assert_eq!(turn, start + 3);
    let window = window_of(&windows, start + 10).clone();
    assert!(
        window.players[0]
            .graveyard
            .iter()
            .any(|id| window.objects[id].name == "Island"),
        "reach: an Island was discarded before the window"
    );
    let count = offers
        .iter()
        .find(|(turn, _)| *turn == start + 10)
        .map(|(_, count)| *count);
    (count, window, first)
}

/// CR 514.1 + CR 504.1 + CR 704.5b + CR 733.2a: a window whose span records a cleanup discard is
/// offered the cards left to draw, since the take answers each discard; a take of that count
/// empties the library and one more is refused.
#[test]
fn a_recorded_cleanup_discard_window_is_offered_its_library_term() {
    let Some(db) = shared_card_db() else { return };
    for (library, left) in [(25, 16), (14, 5)] {
        let (offered, window, first) = first_discard_offer(library, |_| {}, db);
        assert_eq!(
            first,
            library as u32 - 2,
            "{library}: the first window's library term"
        );
        assert_eq!(library_term(&window), left, "{library}");
        assert_eq!(offered, Some(left), "{library}");
        let after = taken(&window, left);
        assert_eq!(
            (after.turn_number, library_term(&after)),
            (window.turn_number + left, 0),
            "{library}"
        );
        assert_declaration_refused(&window, left + 1);
    }
}

/// CR 514.1 + CR 701.9a + CR 733.2a: a cleanup discard is answered by what its readers read of the
/// discarded card. Mysterio's Mirage ("At the beginning of your end step, if you discarded a card
/// this turn, create a 3/3 blue Illusion Villain creature token.") reads whether a card was
/// discarded and Hollow One ("This spell costs {2} less to cast for each card you've cycled or
/// discarded this turn.") how many, never which, so every window is offered its library term.
/// Boneyard Wurm ("Boneyard Wurm's power and toughness are each equal to the number of creature
/// cards in your graveyard.", Grizzly Bears in that graveyard) reads which cards the graveyard
/// holds, so its recorded-discard window is not offered. Bone Miser ("Whenever you discard a land
/// card, add {B}{B}.") reads each discarded card's type, so only cards P0 saw at the offer answer
/// (CR 402.3 + CR 401.2): six repetitions at every window.
#[test]
fn a_cleanup_discard_window_is_offered_what_its_readers_leave_predictable() {
    let Some(db) = shared_card_db() else { return };
    let mirage = |scenario: &mut GameScenario| {
        scenario.add_enchantment_from_oracle(
            P0,
            "Mysterio's Mirage",
            "At the beginning of your end step, if you discarded a card this turn, create a 3/3 \
             blue Illusion Villain creature token.",
        );
    };
    let hollow_one = |scenario: &mut GameScenario| {
        scenario.add_real_card(P0, "Hollow One", Zone::Hand, db);
    };
    for (reader, stage) in [
        ("Mysterio's Mirage", &mirage as &dyn Fn(&mut GameScenario)),
        ("Hollow One", &hollow_one),
    ] {
        let board = sieve_board(25, stage, db);
        let start = board.0.state().turn_number;
        let (offers, windows) = sieve_windows(board, start + 10);
        let window = window_of(&windows, start + 10);
        assert!(
            window.players[0]
                .graveyard
                .iter()
                .any(|id| window.objects[id].name == "Island"),
            "{reader}: reach: an Island was discarded before the window"
        );
        assert_eq!(
            offers,
            (3..=10)
                .map(|turn| (start + turn, 26 - turn))
                .collect::<Vec<_>>(),
            "{reader}"
        );
    }
    let (wurm, window, _) = first_discard_offer(
        25,
        |scenario| {
            scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
            scenario.add_creature_from_oracle(
                P0,
                "Boneyard Wurm",
                0,
                0,
                "Boneyard Wurm's power and toughness are each equal to the number of creature \
                 cards in your graveyard.",
            );
        },
        db,
    );
    assert!(
        window
            .battlefield
            .iter()
            .any(|id| window.objects[id].name == "Boneyard Wurm"),
        "reach: the Wurm survives to the window"
    );
    assert_eq!(wurm, None);

    let windows = warp_windows(25, &["Bone Miser"], 9, db);
    let offered = |turn: u32| {
        windows
            .iter()
            .find(|(window, _)| window.turn_number == turn)
            .unwrap_or_else(|| panic!("no window at turn {turn}"))
            .1
    };
    assert_eq!((3..=8).map(offered).collect::<Vec<_>>(), vec![Some(6); 6]);
    let recorded: Vec<Option<u32>> = windows
        .iter()
        .filter(|(window, _)| {
            window.players[0]
                .graveyard
                .iter()
                .any(|id| window.objects[id].name == "Island")
        })
        .map(|(_, count)| *count)
        .collect();
    assert!(
        !recorded.is_empty(),
        "reach: a window past a recorded discard"
    );
    assert!(
        recorded.iter().all(|count| *count == Some(6)),
        "{recorded:?}"
    );
}

/// The count offered at each of P0's windows of turns 3 through 11 of the Time Warp drive beside
/// `others`, and the turn-11 window, past a recorded cleanup discard.
fn warp_offers_through_discard(
    others: &[&str],
    db: &CardDatabase,
) -> (Vec<Option<u32>>, GameState) {
    let windows = warp_windows(25, others, 9, db);
    let window = |turn: u32| {
        windows
            .iter()
            .find(|(window, _)| window.turn_number == turn)
            .unwrap_or_else(|| panic!("no window at turn {turn}"))
    };
    let last = &window(11).0;
    assert!(
        last.players[0]
            .graveyard
            .iter()
            .any(|id| last.objects[id].name == "Island"),
        "reach: a cleanup discard before turn 11's window"
    );
    ((3..=11).map(|turn| window(turn).1).collect(), last.clone())
}

/// The Time Warp drive's library term at turns 3 through 11.
fn warp_library_terms() -> Vec<Option<u32>> {
    (16..=24).rev().map(Some).collect()
}

/// CR 514.1 + CR 402.3 + CR 733.2a: a take of Bone Miser's first offer (six, at turn 3) answers its
/// one cleanup discard with the Island P0 held at the offer, never a card drawn since: the take
/// ends six turns later with that Island alone in P0's graveyard, Time Warp, Ghostly Flicker and
/// six Islands in hand, P0 at 20 life and holding priority.
#[test]
fn a_take_of_bone_misers_first_offer_discards_the_island_held_at_the_offer() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = warp_board(25, &["Bone Miser"], LoopDetectionMode::Interactive, db);
    let start = runner.state().turn_number;
    warp_until(&mut runner, |state| {
        is_offer(state) || state.turn_number > start + 10
    });
    let offer = runner.state().clone();
    assert!(is_offer(&offer), "reach: an offer");
    assert_eq!((offer.turn_number, fixed(&offer_of(&offer).1)), (3, 6));
    assert_eq!(stated_until(&offer), Some(3));
    let held: Vec<ObjectId> = (offer.players[0].hand.iter().copied())
        .filter(|id| offer.objects[id].name == "Island")
        .collect();
    assert_eq!(held.len(), 1, "reach: P0 holds one Island at the offer");
    take(&mut runner, 6);
    let after = runner.state();
    assert_eq!(after.turn_number, offer.turn_number + 6);
    assert_eq!(
        after.players[0]
            .graveyard
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        held
    );
    let mut hand: Vec<&str> = (after.players[0].hand.iter())
        .map(|id| after.objects[id].name.as_str())
        .collect();
    hand.sort_unstable();
    assert_eq!(
        hand,
        [
            "Ghostly Flicker",
            "Island",
            "Island",
            "Island",
            "Island",
            "Island",
            "Island",
            "Time Warp"
        ]
    );
    assert_eq!(after.players[0].life, 20);
    assert!(matches!(after.waiting_for, WaitingFor::Priority { player } if player == P0));
}

/// CR 603.2 + CR 514.1: Megrim ("Whenever an opponent discards a card, this enchantment deals 2
/// damage to that player.") under P0's control never triggers on P0's cleanup discard, so beside
/// the Time Warp loop every window is offered its library term.
#[test]
fn megrim_under_the_discarding_players_control_leaves_every_window_its_library_term() {
    let Some(db) = shared_card_db() else { return };
    let (offers, last) = warp_offers_through_discard(&["Megrim"], db);
    assert_eq!(offers, warp_library_terms());
    assert_eq!(last.players[0].life, 20);
}

/// CR 514.1 + CR 733.2a: Hobgoblin, Mantled Marauder ("Whenever you discard a card, Hobgoblin gets
/// +2/+0 until end of turn.") triggers on every discard and reads nothing of the card, so any card
/// answers the discard and every window beside the Time Warp loop is offered its library term.
#[test]
fn hobgoblin_beside_the_warp_is_offered_its_library_term_at_every_window() {
    let Some(db) = shared_card_db() else { return };
    let (offers, _) = warp_offers_through_discard(&["Hobgoblin, Mantled Marauder"], db);
    assert_eq!(offers, warp_library_terms());
}

/// CR 514.1 + CR 120.2b + CR 733.2a: Glint-Horn Buccaneer ("Whenever you discard a card, this
/// creature deals 1 damage to each opponent.") reads nothing of the discarded card, so beside the
/// Time Warp loop every window is offered its library term: at turn 7 the first replayed
/// repetition is the last without a cleanup discard and the second makes the first, and at turn 8
/// the first damage sets a damage-kind latch nothing on the board reads.
#[test]
fn glint_horn_buccaneer_beside_the_warp_is_offered_its_library_term_at_every_window() {
    let Some(db) = shared_card_db() else { return };
    let (offers, last) = warp_offers_through_discard(&["Glint-Horn Buccaneer"], db);
    assert_eq!(offers, warp_library_terms());
    assert_eq!(
        last.players[1].life, 17,
        "reach: each of three cleanup discards dealt P1 1 damage"
    );
}

/// Cauldron Familiar ("When this creature enters, each opponent loses 1 life and you gain 1 life.
/// / Sacrifice a Food: Return this card from your graveyard to the battlefield.") cast beside
/// Carrion Feeder ("Sacrifice a creature: Put a +1/+1 counter on this creature.") and Samwise
/// Gamgee, then recurred until the loop is offered; P1 holds Relic of Progenitus ("{T}: Target
/// player exiles a card from their graveyard."). Returns the runner and the Relic.
fn familiar_offered(db: &CardDatabase) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 20);
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Samwise Gamgee", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    let familiar = scenario.add_real_card(P0, "Cauldron Familiar", Zone::Hand, db);
    let relic = scenario.add_real_card(P1, "Relic of Progenitus", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let named = [familiar];
    let score = names(&named);
    cast(&mut runner, familiar, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    for _ in 0..4 {
        for source in [feeder, familiar] {
            let index = ability(runner.state(), source, false);
            activate(&mut runner, source, index);
            settle(&mut runner, &score);
            if is_offer(runner.state()) {
                return (runner, relic);
            }
        }
    }
    panic!(
        "no offer; latest verdict {:?}",
        latest_verdict(runner.state())
    );
}

/// CR 733.2c: "If the shortcut was shortened from the original proposal, the player who now has
/// priority must make a different game choice than what was originally proposed for that
/// player." A Familiar take P1 shortens ends at P1's priority, where P1's bare pass is refused and
/// activating the Relic is accepted; the same take accepted outright owes its seat nothing.
#[test]
fn a_shortened_familiar_take_refuses_the_shorteners_bare_pass() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, relic) = familiar_offered(db);
    act(
        &mut runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(6),
            template: None,
        },
    );
    let mut accepted = GameRunner::from_state(runner.state().clone());
    let before = lives(runner.state());
    act(
        &mut runner,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Shorten { at_iteration: 3 },
        },
    );
    let state = runner.state();
    assert_eq!(
        (lives(state)[1], state.waiting_for.clone()),
        (before[1] - 3, WaitingFor::Priority { player: P1 }),
        "reach: the take performed the three cycles P1 named and ended at P1's priority"
    );
    let pass = engine::game::engine::apply(&mut state.clone(), P1, GameAction::PassPriority);
    assert!(
        matches!(pass, Err(EngineError::ActionNotAllowed(_))),
        "the shortener's bare pass must be refused: {pass:?}"
    );
    let index = ability(runner.state(), relic, false);
    activate(&mut runner, relic, index);

    accept(&mut accepted);
    let WaitingFor::Priority { player } = accepted.state().waiting_for else {
        panic!("{}", accepted.state().waiting_for.variant_name());
    };
    assert!(
        lives(accepted.state())[1] < before[1],
        "reach: the accepted take performed its cycles"
    );
    let pass = engine::game::engine::apply(
        &mut accepted.state().clone(),
        player,
        GameAction::PassPriority,
    );
    assert!(pass.is_ok(), "an accepted take latches nothing: {pass:?}");
}

/// CR 104.2a + CR 733.2a: with P1 at 1 after one hand-made cycle, the Altar period's next
/// repetition wins, so P0 is offered that one repetition and the take ends the game.
#[test]
fn a_period_its_first_replayed_repetition_wins_is_offered_one_repetition() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board_at("Zulaport Cutthroat", &[20, 2], db);
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    let index = ability(runner.state(), altar, true);
    activate(&mut runner, altar, index);
    settle(&mut runner, &score);
    assert_eq!(lives(runner.state()), vec![21, 1]);
    let WaitingFor::LoopShortcut {
        schema,
        predicted_winner,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("no offer: {:?}", latest_verdict(runner.state()));
    };
    assert_eq!(
        (
            &schema.iteration_count,
            schema.deliverable_capacity,
            *predicted_winner
        ),
        (&IterationCount::Fixed(1), 1, Some(P0))
    );
    take(&mut runner, 1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(lives(runner.state()), vec![22, 0]);
}

/// CR 705.1 + CR 733.2a: Goblin Bangchuckers ("{T}: Flip a coin. If you win the flip, this
/// creature deals 2 damage to any target. …") untapped by Freed from the Real ("{U}: Untap enchanted
/// creature.") with P1 at 2: its next repetition wins only on a won flip, so it is refused as
/// random, though this seed's next flip wins.
#[test]
fn a_repetition_that_wins_on_a_flip_is_refused_as_random() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(2, 2);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 4);
    scenario.with_mana_pool(
        P0,
        (0..8)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    let goblin = place(runner.state_mut(), P0, "Goblin Bangchuckers", db);
    let freed = place(runner.state_mut(), P0, "Freed from the Real", db);
    attach_to(runner.state_mut(), freed, goblin);
    runner.state_mut().layers_dirty.mark_full();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let tap = ability(runner.state(), goblin, false);
    let untap = runner.state().objects[&freed]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, a)| a.kind == AbilityKind::Activated)
        .map(|(index, _)| index)
        .nth(1)
        .expect("Freed from the Real's untap ability");
    let at_p1 = |action: &GameAction| {
        i32::from(matches!(
            action,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1))
            }
        ))
    };
    activate(&mut runner, goblin, tap);
    settle(&mut runner, &at_p1);
    assert_eq!(
        lives(runner.state()),
        vec![20, 2],
        "reach: the first flip won"
    );
    activate(&mut runner, freed, untap);
    settle(&mut runner, &at_p1);
    assert!(
        !is_offer(runner.state()),
        "a repetition winning on a flip was offered"
    );
    assert_eq!(
        latest_verdict(runner.state()),
        Err(OfferRefusal::UnpredictableOutcome {
            source: OutcomeSource::Random
        })
    );
    activate(&mut runner, goblin, tap);
    settle(&mut runner, &at_p1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) },
        "reach: the next flip wins"
    );
}

/// CR 800.4a + CR 104.2a + CR 733.2a: the Altar + Gravecrawler + Zulaport Cutthroat period on
/// three seats, P1 at 1 and P2 at 4 after one hand-made cycle: its next repetition eliminates P1
/// but wins no game.
#[test]
fn a_repetition_eliminating_one_of_two_opponents_is_not_offered_as_won() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, altar, gravecrawler) = altar_board_at("Zulaport Cutthroat", &[20, 2, 5], db);
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    let index = ability(runner.state(), altar, true);
    activate(&mut runner, altar, index);
    settle(&mut runner, &score);
    assert_eq!(lives(runner.state()), vec![21, 1, 4]);
    assert!(!is_offer(runner.state()));
    assert_eq!(
        latest_verdict(runner.state()),
        Err(OfferRefusal::NoRecurrence)
    );
    cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    let index = ability(runner.state(), altar, true);
    activate(&mut runner, altar, index);
    settle(&mut runner, &score);
    assert_eq!(
        (
            eliminated(runner.state()),
            runner.state().game_end.is_none()
        ),
        (vec![P1], true),
        "reach: the next repetition eliminates P1 and ends no game"
    );
}

/// Kilo, Apogee Mind ("Whenever Kilo becomes tapped, proliferate.") tapped by Relic of Legends
/// and untapped by Freed from the Real, with Scheming Aspirant ("Whenever you proliferate, each
/// opponent loses 2 life and you gain 2 life."), P0's, on `scenario`'s board with P0 holding the
/// turn and priority: one live cycle, its proliferate naming `named`, leaves each seat at `offered`
/// (life, poison) under the offer.
fn kilo_offer(
    mut scenario: GameScenario,
    offered: &[(i32, u32)],
    named: &[PlayerId],
    db: &CardDatabase,
) -> GameRunner {
    use crate::kilo_live_offer_from_real_dump::{FREED_UNTAP, RELIC_TAP_MANA};
    scenario.at_phase(Phase::PreCombatMain);
    let kilo = scenario.add_real_card(P0, "Kilo, Apogee Mind", Zone::Battlefield, db);
    let relic = scenario.add_real_card(P0, "Relic of Legends", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Scheming Aspirant", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.loop_detection = LoopDetectionMode::Interactive;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    // CR 102.3: the live cycle gains P0 2 life and costs each of its opponents 2.
    for (seat, (life, poison)) in offered.iter().enumerate() {
        let id = PlayerId(seat as u8);
        let start = if id == P0 {
            life - 2
        } else if engine::game::players::is_opponent(state, P0, id) {
            life + 2
        } else {
            *life
        };
        let gained = u32::from(named.contains(&id));
        state.players[seat].life = start;
        state.players[seat].poison_counters = poison - gained;
    }
    let freed = place(runner.state_mut(), P0, "Freed from the Real", db);
    attach_to(runner.state_mut(), freed, kilo);
    let wanted: Vec<TargetRef> = named.iter().copied().map(TargetRef::Player).collect();
    let score = |action: &GameAction| {
        names(&[kilo])(action)
            + chooses_color(ManaType::Blue)(action)
            + i32::from(matches!(action, GameAction::SelectTargets { targets }
                if targets == &wanted))
    };
    activate(&mut runner, relic, RELIC_TAP_MANA);
    settle(&mut runner, &score);
    activate(&mut runner, freed, FREED_UNTAP);
    settle(&mut runner, &score);
    assert_eq!(seat_totals(runner.state()), offered, "reach");
    runner
}

/// [`kilo_offer`] on a Two-Headed Giant board.
fn two_headed_giant_kilo_offer(
    offered: [(i32, u32); 4],
    named: &[PlayerId],
    db: &CardDatabase,
) -> GameRunner {
    kilo_offer(
        GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
        &offered,
        named,
        db,
    )
}

/// CR 733.2c + CR 805.5a: on a Two-Headed Giant turn a loop shortcut P2 shortens
/// ends at P2's priority, where P2's end-of-turn auto-pass is refused and
/// published as such. P2's teammate P3 owes nothing and may still arm theirs.
#[test]
fn a_shortened_two_headed_giant_take_refuses_only_the_shorteners_auto_pass() {
    use engine::game::derived_views::{derive_views, AutoPassRefusal};
    use engine::types::game_state::{AutoPassMode, AutoPassRequest, TurnBoundary};
    let Some(db) = shared_card_db() else { return };
    let (p2, p3) = (PlayerId(2), PlayerId(3));
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    // A seat may shorten only while it holds something else to do.
    scenario.add_real_card(p2, "Lightning Bolt", Zone::Hand, db);
    scenario.add_basic_land(p2, engine::types::mana::ManaColor::Red);
    let mut runner = kilo_offer(
        scenario,
        &[(13, 0), (15, 0), (3, 5), (30, 5)],
        &[p2, p3],
        db,
    );
    act(
        &mut runner,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            template: None,
        },
    );
    while let WaitingFor::RespondToShortcut { player, .. } = runner.state().waiting_for {
        let response = if player == p2 {
            ShortcutResponse::Shorten { at_iteration: 1 }
        } else {
            ShortcutResponse::Accept
        };
        act(&mut runner, GameAction::RespondToShortcut { response });
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: p2 },
        "reach: the take ended at the shortener's priority"
    );

    let arm = GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    };
    for viewer in [P0, P1, p2, p3] {
        assert_eq!(
            derive_views(runner.state(), Some(viewer)).auto_pass_refusal,
            (viewer == p2).then_some(AutoPassRefusal::ShortenedShortcut),
            "viewer {viewer:?}"
        );
    }
    assert!(engine::game::engine::apply(&mut runner.state().clone(), p2, arm.clone()).is_err());
    let mut armed = runner.state().clone();
    engine::game::engine::apply(&mut armed, p3, arm).expect("P3 arms its own auto-pass");
    assert_eq!(
        armed.auto_pass.get(&p3),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        }),
        "stored under P3"
    );
    assert!(
        !armed.auto_pass.contains_key(&p2),
        "nothing under the holder"
    );
    assert_eq!(
        armed.waiting_for,
        runner.state().waiting_for,
        "P2 keeps the window"
    );
    assert_eq!(
        derive_views(&armed, Some(p2)).auto_pass_refusal,
        Some(AutoPassRefusal::ShortenedShortcut)
    );
}

fn seat_totals(state: &GameState) -> Vec<(i32, u32)> {
    state
        .players
        .iter()
        .map(|p| (p.life, p.poison_counters))
        .collect()
}

fn predicted_winner(runner: &GameRunner) -> Option<PlayerId> {
    let WaitingFor::LoopShortcut {
        predicted_winner, ..
    } = runner.state().waiting_for
    else {
        panic!("an offer, got {:?}", runner.state().waiting_for);
    };
    predicted_winner
}

/// CR 704.6a + CR 704.6b + CR 104.2c: the opposing team's 5 + 5 shared poison plus 2 a repetition
/// reaches fifteen at the third, while its 3 + 30 shared life less 4 a repetition is still 25
/// after the second; the offer counts and names that poison loss, including when a proposer's
/// teammate is below 0 life but the team total is not.
#[test]
fn a_two_headed_giant_offer_counts_the_opposing_teams_shared_loss() {
    let Some(db) = shared_card_db() else { return };
    let opponents = [PlayerId(2), PlayerId(3)];
    for offered in [
        [(13, 0), (15, 0), (3, 5), (30, 5)],
        [(30, 0), (-3, 0), (3, 5), (30, 5)],
    ] {
        let mut runner = two_headed_giant_kilo_offer(offered, &opponents, db);
        let (count, capacity, certificate) = offered_parts(&runner);
        assert_eq!(
            (count, capacity),
            (IterationCount::Fixed(3), 3),
            "{offered:?}"
        );
        assert_eq!(
            certificate.win_kind,
            Some(WinKind::PoisonLoss),
            "{offered:?}"
        );
        assert_eq!(predicted_winner(&runner), Some(P0), "{offered:?}");
        let events = take(&mut runner, 3);
        assert_eq!(
            losses_in(&events),
            [
                (PlayerId(2), BTreeSet::from([LossReason::Poison])),
                (PlayerId(3), BTreeSet::from([LossReason::Poison])),
            ],
            "{offered:?}"
        );
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::GameOver { winner: Some(P0) }
            ),
            "{offered:?}: {:?}",
            runner.state().waiting_for
        );
    }
}

/// CR 704.6b + CR 733.2a: the proposer's team holds 12 shared poison plus 1 a repetition and
/// reaches fifteen at the third, before the opponents' 8 plus 2 does at the fourth, so the most
/// the offer counts is 2, and a declared 3 is refused. The take of 2 ends nothing, so neither the
/// offer nor its proposal names a win.
#[test]
fn a_two_headed_giant_offer_never_eliminates_the_proposers_team() {
    let Some(db) = shared_card_db() else { return };
    let offered = [(13, 0), (15, 12), (30, 4), (30, 4)];
    let mut runner = two_headed_giant_kilo_offer(offered, &[P1, PlayerId(2), PlayerId(3)], db);
    let (count, capacity, certificate) = offered_parts(&runner);
    assert_eq!((count, capacity), (IterationCount::Fixed(2), 2));
    assert_eq!(
        (certificate.win_kind, certificate.win_kind_at),
        (None, None)
    );
    assert_eq!(predicted_winner(&runner), None);
    let declared = proposed(runner.state().clone(), 2);
    let WaitingFor::RespondToShortcut { proposal, .. } = &declared.waiting_for else {
        unreachable!("proposed")
    };
    assert_eq!(
        (
            proposal.win_kind,
            proposal.win_kind_at,
            proposal.predicted_winner
        ),
        (None, None, None)
    );

    let mut over = GameRunner::from_state(runner.state().clone());
    over.act(GameAction::DeclareShortcut {
        count: IterationCount::Fixed(3),
        template: None,
    })
    .expect("an over-capacity declaration is answered, not an error");
    assert!(matches!(
        over.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(seat_totals(over.state()), offered);

    let events = take(&mut runner, 2);
    assert!(losses_in(&events).is_empty());
    assert!(eliminated(runner.state()).is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 704.6b + CR 104.2c: the opposing team's 10 shared poison plus 2 a repetition reaches
/// fifteen at the third, ending the game while the proposer's team, at 10 plus 1, holds 13.
#[test]
fn a_two_headed_giant_offer_ends_at_the_opposing_teams_earlier_crossing() {
    let Some(db) = shared_card_db() else { return };
    let offered = [(13, 0), (15, 10), (30, 5), (30, 5)];
    let mut runner = two_headed_giant_kilo_offer(offered, &[P1, PlayerId(2), PlayerId(3)], db);
    let (count, _, certificate) = offered_parts(&runner);
    assert_eq!(count, IterationCount::Fixed(3));
    assert_eq!(certificate.win_kind, Some(WinKind::PoisonLoss));
    assert_eq!(predicted_winner(&runner), Some(P0));
    let events = take(&mut runner, 3);
    assert_eq!(
        losses_in(&events),
        [
            (PlayerId(2), BTreeSet::from([LossReason::Poison])),
            (PlayerId(3), BTreeSet::from([LossReason::Poison])),
        ]
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
    assert!(!runner.state().players[1].is_eliminated);
}

/// Asserts `runner`'s offer counts `n`, names `kind` won at `n` by P0, and declares it so, then
/// takes it: the seats leave with `losses` and P0 wins.
fn assert_offered_win(
    runner: &mut GameRunner,
    n: u32,
    kind: WinKind,
    losses: &[(PlayerId, LossReason)],
) {
    let (count, capacity, certificate) = offered_parts(runner);
    assert_eq!((count, capacity), (IterationCount::Fixed(n), n));
    let named = (Some(kind), Some(n));
    assert_eq!((certificate.win_kind, certificate.win_kind_at), named);
    assert_eq!(predicted_winner(runner), Some(P0));
    let declared = proposed(runner.state().clone(), n);
    let WaitingFor::RespondToShortcut { proposal, .. } = &declared.waiting_for else {
        unreachable!("proposed")
    };
    assert_eq!((proposal.win_kind, proposal.win_kind_at), named);
    let events = take(runner, n);
    let expected: Vec<_> = losses
        .iter()
        .map(|&(seat, reason)| (seat, BTreeSet::from([reason])))
        .collect();
    assert_eq!(losses_in(&events), expected);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(P0) }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

/// CR 704.6b + CR 810.8a: the opposing team's 9 + 5 shared poison reaches fifteen when the first
/// repetition's proliferate gives P3 a sixth, removing both opponents at 30 team life; the counted
/// win is named for poison, including when the proposer's teammate is below 0 life but the team
/// total is not.
#[test]
fn a_two_headed_giant_counted_win_is_named_by_the_teams_recorded_loss() {
    let Some(db) = shared_card_db() else { return };
    for offered in [
        [(13, 0), (15, 0), (15, 9), (15, 5)],
        [(32, 0), (-3, 0), (15, 9), (15, 5)],
    ] {
        let mut runner = two_headed_giant_kilo_offer(offered, &[P3], db);
        assert_offered_win(
            &mut runner,
            1,
            WinKind::PoisonLoss,
            &[(P2, LossReason::Poison), (P3, LossReason::Poison)],
        );
    }
}

/// CR 904.2b + CR 102.3 + CR 704.5c + CR 704.5a: facing the archenemy P1, P0's fellow hero P2
/// leaves to its tenth poison counter from the proliferate, then Scheming Aspirant drains the
/// archenemy, P0's one opponent, from 2 to 0; the teammate's loss names no part of the win.
#[test]
fn a_teammates_loss_in_the_winning_repetition_does_not_name_the_win() {
    let Some(db) = shared_card_db() else { return };
    let format = FormatConfig {
        archenemy_player: Some(P1),
        ..FormatConfig::archenemy()
    };
    let mut runner = kilo_offer(
        GameScenario::new_with_format(format, 3, 42),
        &[(20, 0), (2, 0), (20, 9)],
        &[P2],
        db,
    );
    assert_offered_win(
        &mut runner,
        1,
        WinKind::LethalDamage,
        &[(P2, LossReason::Poison), (P1, LossReason::LifeTotal)],
    );
}

/// CR 704.6a + CR 704.6b: the opposing team's 8 shared life loses 4 a repetition and reaches 0 at
/// the second, while the proposer's team poison, 12 plus 1 a repetition from proliferating P1, is
/// 14; the counted win is named for life.
#[test]
fn a_two_headed_giant_counted_win_reads_no_poison_on_the_proposers_team() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = two_headed_giant_kilo_offer([(13, 0), (15, 12), (4, 0), (4, 0)], &[P1], db);
    assert_offered_win(
        &mut runner,
        2,
        WinKind::LethalDamage,
        &[(P2, LossReason::LifeTotal), (P3, LossReason::LifeTotal)],
    );
    assert!(!runner.state().players[1].is_eliminated);
}

/// CR 704.5c + CR 704.5a: P1 leaves to its tenth poison counter from the proliferate, then
/// Scheming Aspirant drains P2 from 2 to 0 in the same repetition; two reasons name no single win.
#[test]
fn a_counted_win_with_two_reasons_is_named_immediate() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = kilo_offer(
        GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42),
        &[(20, 0), (20, 9), (2, 0)],
        &[P1],
        db,
    );
    assert_offered_win(
        &mut runner,
        1,
        WinKind::ImmediateWin,
        &[(P1, LossReason::Poison), (P2, LossReason::LifeTotal)],
    );
}

/// CR 704.6b + CR 733.2a: the opposing team's 7 shared poison plus 1 a repetition reaches fifteen
/// at the eighth repetition's proliferate, before its drain takes the team's last 2 life; the
/// threshold offer names the poison win its performance records, at eight.
#[test]
fn a_threshold_offers_performed_win_is_named_by_its_recorded_loss() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = two_headed_giant_kilo_offer([(13, 0), (15, 0), (15, 7), (15, 0)], &[P2], db);
    assert_offered_win(
        &mut runner,
        8,
        WinKind::PoisonLoss,
        &[(P2, LossReason::Poison), (P3, LossReason::Poison)],
    );
}

/// CR 704.5a + CR 704.5c + CR 104.2a: P1's 6 life falls 2 a repetition and reaches 0 at the third;
/// P2's 6 poison plus 1 a repetition reaches ten at the fourth, leaving P0 alone. The threshold
/// offer names the win by the fourth repetition's poison, not P1's earlier departure.
#[test]
fn a_threshold_offers_performed_win_is_named_by_its_last_repetition() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = kilo_offer(
        GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42),
        &[(20, 0), (6, 0), (20, 6)],
        &[P2],
        db,
    );
    assert_offered_win(
        &mut runner,
        4,
        WinKind::PoisonLoss,
        &[(P1, LossReason::LifeTotal), (P2, LossReason::Poison)],
    );
}

/// CR 704.5c at the host's poison-loss threshold + CR 704.5a + CR 733.2a: P1's 10 life falls 2 a
/// repetition and reaches 0 at the fifth; its 6 poison plus 1 a repetition reaches ten at the
/// fourth but twelve only at the sixth. The threshold offer counts and names whichever the host's
/// threshold makes first.
#[test]
fn a_threshold_offer_counts_and_names_the_hosts_poison_threshold() {
    let Some(db) = shared_card_db() else { return };
    for (threshold, n, kind, reason) in [
        (10, 4, WinKind::PoisonLoss, LossReason::Poison),
        (12, 5, WinKind::LethalDamage, LossReason::LifeTotal),
    ] {
        let format = FormatConfig {
            poison_counter_threshold: Some(threshold),
            ..FormatConfig::standard()
        };
        let mut runner = kilo_offer(
            GameScenario::new_with_format(format, 2, 42),
            &[(22, 0), (10, 6)],
            &[P1],
            db,
        );
        assert_offered_win(&mut runner, n, kind, &[(P1, reason)]);
    }
}

/// Takes `count` repetitions of `runner`'s offered period with capture armed; the starts of the
/// captured repetitions, then the last one's end.
fn captured_frames(runner: &mut GameRunner, count: u32) -> Vec<GameState> {
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    let _every = engine::game::period_batch::PerformEveryRepetition::enter();
    take(runner, count);
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(captures.len(), count as usize);
    let mut frames: Vec<GameState> = captures.iter().map(|c| c.start.clone()).collect();
    frames.push(captures.last().expect("a capture").end.clone());
    frames
}

/// The life deltas a repetition's journal slice records.
fn life_deltas(slice: &engine::analysis::repetition_delta::RepetitionSlice) -> Vec<i32> {
    use engine::types::resolved_commands::{ResolvedPlayerEdit, ResolvedRulesCommand};
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::PlayerEdit(edit)) => match edit.edit {
                ResolvedPlayerEdit::Life { delta } => Some(delta),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// CR 733.2a: Aetherflux Reservoir ("Whenever you cast a spell, you gain 1 life for each spell
/// you've cast this turn.") gains one more life each repetition of the Altar + Gravecrawler +
/// Genesis Chamber period, which casts one Gravecrawler; the linear leaf predicts that rise from
/// the gain's quantity, so condition 1 holds with it and fails without it.
#[test]
fn aetherflux_gain_matches_its_linear_leaf() {
    use engine::analysis::repetition_delta::{
        linear_prediction_for_tests, probe_certification_for_tests,
        probe_certification_without_predictions_for_tests, slice_between, GrowthLeaf,
    };
    use engine::types::ability::{QuantityExpr, RoundingMode};
    use engine::types::resolved_commands::{ResolvedPlayerEdit, ResolvedRulesCommand};
    let mut runner = altar_payoffs_offered(&["Genesis Chamber", "Aetherflux Reservoir"])
        .expect("the checked-in fixture holds every card");
    let s = captured_frames(&mut runner, 2);
    let frames = [&s[0], &s[1], &s[2]];
    let second = slice_between(&s[1], &s[2]).expect("one turn");
    let gain = second
        .entries
        .iter()
        .find_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::StackPush(push)) => match &push.entry.kind {
                StackEntryKind::TriggeredAbility { ability, .. }
                    if matches!(ability.effect, Effect::GainLife { .. }) =>
                {
                    Some(ability.clone())
                }
                _ => None,
            },
            _ => None,
        })
        .expect("the slice pushes Aetherflux's trigger");
    let first = slice_between(&s[0], &s[1]).expect("one turn");
    let (before, after) = (life_deltas(&first), life_deltas(&second));
    assert_eq!(before.len(), after.len());
    assert!(
        before.iter().zip(&after).any(|(a, b)| a != b),
        "{before:?} {after:?}"
    );

    let leafed =
        probe_certification_for_tests(frames, GameState::clone, P0, |_| {}).expect("one shape");
    assert!(leafed.condition_one);
    assert_eq!(leafed.leaf, GrowthLeaf::Linear);
    let bare = probe_certification_without_predictions_for_tests(frames, GameState::clone, P0)
        .expect("one shape");
    assert!(!bare.condition_one);
    let off = probe_certification_for_tests(frames, GameState::clone, P0, |slice| {
        let edited = slice.entries.iter_mut().any(|entry| {
            match &mut std::sync::Arc::make_mut(entry).command {
                Some(ResolvedRulesCommand::PlayerEdit(edit)) => match &mut edit.edit {
                    ResolvedPlayerEdit::Life { delta } => {
                        *delta += 1;
                        true
                    }
                    _ => false,
                },
                _ => false,
            }
        });
        assert!(edited);
    })
    .expect("one shape");
    assert!(!off.condition_one, "a rise one more than predicted");

    let Effect::GainLife { amount, .. } = &gain.effect else {
        unreachable!("matched above");
    };
    assert!(matches!(amount, QuantityExpr::Ref { .. }), "{amount:?}");
    let predict = |expr: &QuantityExpr| {
        linear_prediction_for_tests(expr, frames, gain.controller, gain.source_id)
    };
    let inner = Box::new(amount.clone());
    assert_eq!(predict(amount), Some(1));
    assert_eq!(
        predict(&QuantityExpr::Multiply {
            factor: 2,
            inner: inner.clone()
        }),
        Some(2)
    );
    assert_eq!(
        predict(&QuantityExpr::Offset {
            inner: inner.clone(),
            offset: 1
        }),
        Some(1)
    );
    assert_eq!(
        predict(&QuantityExpr::DivideRounded {
            inner,
            divisor: 2,
            rounding: RoundingMode::Down
        }),
        None
    );
}

/// The nonzero rises of the second measured repetition's life deltas over `s`'s frames, and the
/// linear prediction of each life gain trigger that repetition pushes.
fn gain_rises_and_predictions(s: &[GameState]) -> (Vec<i32>, Vec<Option<i128>>) {
    use engine::analysis::repetition_delta::{linear_prediction_for_tests, slice_between};
    use engine::types::resolved_commands::ResolvedRulesCommand;
    let frames = [&s[0], &s[1], &s[2]];
    let second = slice_between(&s[1], &s[2]).expect("one turn");
    let (before, after) = (
        life_deltas(&slice_between(&s[0], &s[1]).expect("one turn")),
        life_deltas(&second),
    );
    assert_eq!(before.len(), after.len());
    let rises = before
        .iter()
        .zip(&after)
        .map(|(a, b)| b - a)
        .filter(|&rise| rise != 0)
        .collect();
    let predictions = second
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::StackPush(push)) => match &push.entry.kind {
                StackEntryKind::TriggeredAbility { ability, .. } => match &ability.effect {
                    Effect::GainLife { amount, .. } => Some(linear_prediction_for_tests(
                        amount,
                        frames,
                        ability.controller,
                        ability.source_id,
                    )),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .collect();
    (rises, predictions)
}

/// CR 733.2a + CR 119.3: two Aetherflux Reservoirs ("Whenever you cast a spell, you gain 1 life
/// for each spell you've cast this turn.") each gain one more life each Altar + Gravecrawler +
/// Genesis Chamber repetition, so P0's life moves by two amounts of one rise, and each Reservoir
/// trigger predicts one such amount on P0's life: each amount takes one prediction.
#[test]
fn equal_predicted_rises_on_one_balance_are_predicted() {
    use engine::analysis::repetition_delta::{probe_certification_for_tests, GrowthLeaf};
    let mut runner = altar_payoffs_offered(&[
        "Genesis Chamber",
        "Aetherflux Reservoir",
        "Aetherflux Reservoir",
    ])
    .expect("the checked-in fixture holds every card");
    let s = captured_frames(&mut runner, 2);
    assert_eq!(
        gain_rises_and_predictions(&s),
        (vec![1, 1], vec![Some(1), Some(1)]),
        "reach: two gains rise by one, and each is predicted to"
    );
    let probe = probe_certification_for_tests([&s[0], &s[1], &s[2]], GameState::clone, P0, |_| {})
        .expect("one shape");
    assert!(probe.condition_one);
    assert_eq!(probe.leaf, GrowthLeaf::Linear);
}

/// CR 614.1a: Angel of Vitality ("If you would gain life, you gain that much life plus 1
/// instead.") may replace Aetherflux Reservoir's gain; the prediction reads through the
/// replacement, and condition 1 matches it to the gain's measured rise.
#[test]
fn a_gain_an_additive_replacement_may_modify_is_predicted() {
    use engine::analysis::repetition_delta::probe_certification_for_tests;
    let mut runner = altar_payoffs_offered(&[
        "Genesis Chamber",
        "Aetherflux Reservoir",
        "Angel of Vitality",
    ])
    .expect("the checked-in fixture holds every card");
    let s = captured_frames(&mut runner, 2);
    assert_eq!(
        gain_rises_and_predictions(&s),
        (vec![1], vec![Some(1)]),
        "reach: the gain rises by one, as predicted"
    );
    let probe = probe_certification_for_tests([&s[0], &s[1], &s[2]], GameState::clone, P0, |_| {})
        .expect("one shape");
    assert!(probe.condition_one);
}

/// The root node's reach of the triggered ability on `state`'s stack whose effect `is` matches.
fn trigger_root_reach(state: &GameState, is: impl Fn(&Effect) -> bool) -> Vec<TargetRef> {
    let entry = state
        .stack
        .iter()
        .find(|entry| {
            matches!(&entry.kind, StackEntryKind::TriggeredAbility { ability, .. }
                if is(&ability.effect))
        })
        .expect("the trigger is on the stack");
    engine::game::effects::stack_reach::stack_entry_node_reach(state, entry)
        .into_iter()
        .next()
        .expect("the root node")
        .acted_on
}

/// Aetherflux Reservoir's trigger on the stack after P0 casts Gravecrawler, with `others`
/// placed.
fn reservoir_gain_reach(others: &[(PlayerId, &str)]) -> Vec<TargetRef> {
    let db = shared_card_db().expect("card db");
    let (mut runner, _, gravecrawler) = altar_board(Some("Aetherflux Reservoir"), db);
    for (seat, name) in others {
        place(runner.state_mut(), *seat, name, db);
    }
    cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
    trigger_root_reach(runner.state(), |effect| {
        matches!(effect, Effect::GainLife { .. })
    })
}

/// CR 119.3 + CR 614.1a: Aetherflux Reservoir ("Whenever you cast a spell, you gain 1 life for
/// each spell you've cast this turn.") acts on its controller, unless Boon Reflection ("If you
/// would gain life, you gain twice that much life instead.") or an opponent's Tainted Remedy ("If
/// an opponent would gain life, that player loses that much life instead.") may replace the gain.
/// P0's own Tainted Remedy names only P0's opponents.
#[test]
fn a_life_gain_acts_on_its_player_unless_a_replacement_may_modify_it() {
    let p0 = vec![TargetRef::Player(P0)];
    assert_eq!(reservoir_gain_reach(&[]), p0);
    assert_eq!(reservoir_gain_reach(&[(P0, "Tainted Remedy")]), p0);
    assert_eq!(reservoir_gain_reach(&[(P0, "Boon Reflection")]), Vec::new());
    assert_eq!(reservoir_gain_reach(&[(P1, "Tainted Remedy")]), Vec::new());
}

/// Aether Hub's enters trigger on the stack after P0 plays it, with `others` on the battlefield.
fn hub_energy_reach(others: &[(PlayerId, &str)]) -> Vec<TargetRef> {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hub = scenario.add_real_card(P0, "Aether Hub", Zone::Hand, db);
    for (seat, name) in others {
        scenario.add_real_card(*seat, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&hub].card_id;
    act(
        &mut runner,
        GameAction::PlayLand {
            object_id: hub,
            card_id,
        },
    );
    trigger_root_reach(runner.state(), |effect| {
        matches!(effect, Effect::GainEnergy { .. })
    })
}

/// CR 107.14 + CR 122.1 + CR 614.1a: Aether Hub ("When this land enters, you get {E} (an energy
/// counter).") puts the counter on its controller, unless Lae'zel, Vlaakith's Champion ("If you
/// would put one or more counters on a creature or planeswalker you control or on yourself, put
/// that many plus one of each of those kinds of counters on that permanent or player instead.")
/// or an opponent's Vorinclex, Monstrous Raider ("If an opponent would put one or more counters on
/// a permanent or player, they put half that many of each of those kinds of counters on that
/// permanent or player instead, rounded down.") may replace the placement. An opponent's Lae'zel
/// names only its own controller.
#[test]
fn an_energy_gain_acts_on_its_controller_unless_a_replacement_may_modify_it() {
    let p0 = vec![TargetRef::Player(P0)];
    assert_eq!(hub_energy_reach(&[]), p0);
    assert_eq!(
        hub_energy_reach(&[(P1, "Lae'zel, Vlaakith's Champion")]),
        p0
    );
    assert_eq!(
        hub_energy_reach(&[(P0, "Lae'zel, Vlaakith's Champion")]),
        Vec::new()
    );
    assert_eq!(
        hub_energy_reach(&[(P1, "Vorinclex, Monstrous Raider")]),
        Vec::new()
    );
}

/// The damage amounts a repetition's journal slice records.
fn damage_amounts(slice: &engine::analysis::repetition_delta::RepetitionSlice) -> Vec<u32> {
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::LedgerEdit(edit)) => match &edit.edit {
                ResolvedLedgerEdit::DamageDealt { record, .. } => Some(record.amount),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// CR 613.4c + CR 733.2a: beside Moraug, Fury of Akoum ("Each creature you control gets +1/+0
/// for each time it has attacked this turn."), Hellkite Charger deals one more damage each
/// repetition; the growth-read leaf admits the rise its certification of the arm covers. Without
/// Moraug the damage is constant and the arm covers history only. Each repetition leaves one more
/// pending additional combat (CR 500.8), so condition 1 refuses with or without Moraug.
#[test]
fn moraug_damage_matches_the_growth_read_leaf() {
    use engine::analysis::repetition_delta::{
        growth_read_verdict_for_tests, probe_certification_for_tests,
        probe_certification_without_predictions_for_tests, slice_between, GrowthLeaf,
    };
    let db = shared_card_db().expect("card db");
    let mode = LoopDetectionMode::Interactive;
    for (others, verdict, leaf) in [
        (
            &["Moraug, Fury of Akoum"][..],
            RecurrenceCover::GrowthRead,
            GrowthLeaf::Linear,
        ),
        (&[][..], RecurrenceCover::History, GrowthLeaf::Constant),
    ] {
        let (mut runner, charger) = charger_board(7, true, others, mode, db);
        charger_until(
            &mut runner,
            charger,
            |_| true,
            |state| is_offer(state) || combats_begun(state) > 6,
        );
        assert!(is_offer(runner.state()), "{others:?}: reach the offer");
        let s = captured_frames(&mut runner, 2);
        let frames = [&s[0], &s[1], &s[2]];
        let first = damage_amounts(&slice_between(&s[0], &s[1]).expect("one turn"));
        let second = damage_amounts(&slice_between(&s[1], &s[2]).expect("one turn"));
        assert!(!second.is_empty(), "{others:?}: the slice deals damage");
        assert_eq!(
            first != second,
            leaf == GrowthLeaf::Linear,
            "{first:?} {second:?}"
        );

        assert_eq!(
            growth_read_verdict_for_tests(frames, GameState::clone, P0),
            ObjectGrowthVerdict::ResourceRecurrence(Some(verdict)),
            "{others:?}"
        );
        let leafed =
            probe_certification_for_tests(frames, GameState::clone, P0, |_| {}).expect("one shape");
        assert_eq!(leafed.leaf, leaf, "{others:?}");
        let bare = probe_certification_without_predictions_for_tests(frames, GameState::clone, P0)
            .expect("one shape");
        assert_eq!(bare.leaf, GrowthLeaf::Constant, "{others:?}");
        assert!(!leafed.condition_one && !bare.condition_one, "{others:?}");
        assert!(
            carries_an_optional_effect_frame(&slice_between(&s[1], &s[2]).expect("one turn")),
            "{others:?}: the Charger's trigger parks at its choice"
        );
    }
}

fn carries_an_optional_effect_frame(
    slice: &engine::analysis::repetition_delta::RepetitionSlice,
) -> bool {
    use engine::types::resolution::ResolutionFrame;
    use engine::types::resolved_commands::{ResolvedFrameTransition, ResolvedRulesCommand};
    slice.entries.iter().any(|entry| {
        matches!(
            &entry.command,
            Some(ResolvedRulesCommand::FrameTransition(command)) if matches!(
                &command.transition,
                ResolvedFrameTransition::Push { frame }
                | ResolvedFrameTransition::InsertParentOfActive { frame }
                | ResolvedFrameTransition::ParkBeneathLivePrompt { frame }
                | ResolvedFrameTransition::ReplaceActive { frame }
                    if matches!(frame, ResolutionFrame::OptionalEffect(_))
            )
        )
    })
}

/// The journal slices of the repetitions after the first three of `frames`, each beside the slice
/// the delta measured over those three predicts for it.
fn predicted_and_performed(
    frames: &[GameState],
) -> Vec<(
    engine::analysis::repetition_delta::RepetitionSlice,
    engine::analysis::repetition_delta::RepetitionSlice,
)> {
    use engine::analysis::repetition_delta::{predicted_slices_for_tests, slice_between};
    let starts: Vec<&GameState> = frames[2..frames.len() - 1].iter().collect();
    let predicted = predicted_slices_for_tests(
        [&frames[0], &frames[1], &frames[2]],
        GameState::clone,
        P0,
        &starts,
    )
    .expect("the measured slices have one shape and every prediction advances");
    let performed = frames[2..]
        .windows(2)
        .map(|pair| slice_between(&pair[0], &pair[1]).expect("one turn"));
    predicted.into_iter().zip(performed).collect()
}

fn is_extra_phase_resume(
    entry: &engine::types::resolved_commands::ResolvedCommandJournalEntry,
) -> bool {
    use engine::types::resolved_commands::{ResolvedPromptTransition, ResolvedRulesCommand};
    matches!(
        entry.command.as_ref(),
        Some(ResolvedRulesCommand::PromptTransition(command))
            if matches!(command.transition, ResolvedPromptTransition::ExtraPhaseResume { .. })
    )
}

/// The life totals reported by the life-change events a slice's triggered abilities carry.
fn reported_life_totals(slice: &engine::analysis::repetition_delta::RepetitionSlice) -> Vec<i32> {
    use engine::types::resolved_commands::ResolvedRulesCommand;
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::StackPush(push)) => match &push.entry.kind {
                StackEntryKind::TriggeredAbility {
                    trigger_event: Some(GameEvent::LifeChanged { new_total, .. }),
                    ..
                } => new_total.total(),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Hellkite Charger, Moraug, Fury of Akoum and Exquisite Blood under P0, driven to the Charger's
/// offer: the starts of four taken repetitions, then the last one's end.
fn blood_frames(db: &CardDatabase) -> Vec<GameState> {
    let (mut runner, charger) = charger_board(
        7,
        true,
        &["Moraug, Fury of Akoum", "Exquisite Blood"],
        LoopDetectionMode::Interactive,
        db,
    );
    charger_until(
        &mut runner,
        charger,
        |_| true,
        |state| is_offer(state) || combats_begun(state) > 6,
    );
    assert!(is_offer(runner.state()), "reach the Charger's offer");
    captured_frames(&mut runner, 4)
}

/// CR 733.2a: a linear delta predicts each later repetition as performed. Aetherflux Reservoir
/// ("Whenever you cast a spell, you gain 1 life for each spell you've cast this turn.") gains one
/// more life each Altar + Gravecrawler + Genesis Chamber repetition. Beside Moraug, Fury of Akoum
/// ("Each creature you control gets +1/+0 for each time it has attacked this turn."), Hellkite
/// Charger deals one more combat damage each repetition, and Exquisite Blood ("Whenever an
/// opponent loses life, you gain that much life.") carries the opponent's life total, which falls
/// by one more each repetition. The Charger's board also leaves one more pending combat phase each
/// repetition (CR 500.8), so condition 1 refuses it and its life-total prediction is compared
/// without the extra-phase resume entries.
#[test]
fn a_linear_delta_predicts_its_later_repetitions() {
    use engine::analysis::repetition_delta::{
        condition_one_equal_for_tests, probe_certification_for_tests, slice_between, GrowthLeaf,
    };
    let db = shared_card_db().expect("card db");
    let aetherflux = {
        let mut runner = altar_payoffs_offered(&["Genesis Chamber", "Aetherflux Reservoir"])
            .expect("the checked-in fixture holds every card");
        captured_frames(&mut runner, 4)
    };
    let blood = blood_frames(db);
    let totals: Vec<Vec<i32>> = blood
        .windows(2)
        .map(|pair| reported_life_totals(&slice_between(&pair[0], &pair[1]).expect("one turn")))
        .collect();
    assert!(
        totals.iter().all(|totals| totals.len() == 1)
            && totals[1][0] - totals[0][0] != totals[2][0] - totals[1][0],
        "reach: each repetition carries one life total, falling faster each time: {totals:?}"
    );
    for (board, frames) in [("Aetherflux", &aetherflux), ("Exquisite Blood", &blood)] {
        let probe = probe_certification_for_tests(
            [&frames[0], &frames[1], &frames[2]],
            GameState::clone,
            P0,
            |_| {},
        )
        .expect("one shape");
        assert_eq!(probe.leaf, GrowthLeaf::Linear, "{board}");
        let growing_resume = board == "Exquisite Blood";
        assert_eq!(probe.condition_one, !growing_resume, "{board}");
        let pairs = predicted_and_performed(frames);
        assert_eq!(pairs.len(), 2, "{board}");
        for (at, (predicted, performed)) in pairs.iter().enumerate() {
            let (mut predicted, mut performed) = (predicted.clone(), performed.clone());
            if growing_resume {
                assert!(
                    !condition_one_equal_for_tests(&predicted, &performed),
                    "{board}"
                );
                for slice in [&mut predicted, &mut performed] {
                    slice.entries.retain(|entry| !is_extra_phase_resume(entry));
                }
            }
            assert!(
                condition_one_equal_for_tests(&predicted, &performed),
                "{board}: repetition {} predicted as performed",
                at + 3
            );
        }
    }
}

/// CR 120.10 + CR 733.2a: on the Hellkite Charger, Moraug, Fury of Akoum and Exquisite Blood
/// board, P0's gain rises each repetition with the Charger's damage to P1; damage to a player is
/// never excess, so each predicted repetition records the damage with no excess, as performed.
#[test]
fn a_rising_gain_does_not_grow_another_players_excess_damage() {
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
    let db = shared_card_db().expect("card db");
    let damage_to_p1 = |slice: &engine::analysis::repetition_delta::RepetitionSlice| {
        slice
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::LedgerEdit(edit)) => match &edit.edit {
                    ResolvedLedgerEdit::DamageDealt { record, .. }
                        if record.target == TargetRef::Player(P1) =>
                    {
                        Some((record.amount, record.excess))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let pairs = predicted_and_performed(&blood_frames(db));
    assert_eq!(pairs.len(), 2);
    let performed: Vec<_> = pairs.iter().map(|(_, slice)| damage_to_p1(slice)).collect();
    assert!(
        performed
            .iter()
            .all(|damage| damage.len() == 1 && damage[0].1 == 0)
            && performed[1][0].0 == performed[0][0].0 + 1,
        "reach: the Charger deals P1 one more damage each repetition, none excess: {performed:?}"
    );
    for (at, (predicted, _)) in pairs.iter().enumerate() {
        assert_eq!(
            damage_to_p1(predicted),
            performed[at],
            "repetition {}",
            at + 3
        );
    }
}

/// P0's priority frames over `cycles` manual Altar cycles on the Zulaport Cutthroat ("Whenever
/// this creature or another creature you control dies, each opponent loses 1 life and you gain 1
/// life.") board from P0 at `life`, beside Phial of Galadriel ("If you would gain life while you
/// have 5 or less life, you gain twice that much life instead.").
fn zulaport_phial_frames(life: i32, cycles: usize, db: &CardDatabase) -> Vec<GameState> {
    let (mut runner, altar, gravecrawler) = altar_board_at("Zulaport Cutthroat", &[life, 20], db);
    place(runner.state_mut(), P0, "Phial of Galadriel", db);
    let mut frames = vec![runner.state().clone()];
    for _ in 0..cycles {
        altar_cycle(&mut runner, altar, gravecrawler);
        frames.push(runner.state().clone());
    }
    frames
}

/// CR 733.1b: the two-frame query names the measured repetition across which Phial of
/// Galadriel's "5 or less life" read changes its answer: P0's lives 3, 5, 7 change it in the
/// second, 5, 7, 8 in the first, and 1, 3, 5 in neither.
#[test]
fn two_frame_names_the_repetition_a_read_changes_across() {
    use engine::analysis::repetition_delta::{two_frame, MeasuredRepetition};
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let from_three = zulaport_phial_frames(3, 3, db);
    assert_eq!(
        from_three
            .iter()
            .map(|s| s.players[0].life)
            .collect::<Vec<_>>(),
        vec![3, 5, 7, 8],
        "reach: the gain doubles at 5 or less"
    );
    fn triple(frames: &[GameState]) -> [&GameState; 3] {
        [&frames[0], &frames[1], &frames[2]]
    }
    assert_eq!(
        two_frame(triple(&from_three)),
        Some(MeasuredRepetition::Second)
    );
    assert_eq!(
        two_frame(triple(&from_three[1..])),
        Some(MeasuredRepetition::First)
    );
    let from_one = zulaport_phial_frames(1, 2, db);
    assert_eq!(
        from_one
            .iter()
            .map(|s| s.players[0].life)
            .collect::<Vec<_>>(),
        vec![1, 3, 5]
    );
    assert_eq!(two_frame(triple(&from_one)), None);
}

/// CR 603.4 + CR 608.2c: Spawn of Mayhem ("At the beginning of your upkeep, this creature deals 1
/// damage to each player. Then if you have 10 or less life, put a +1/+1 counter on this
/// creature.") never triggers in the Altar–Zulaport period, so two_frame names no measured
/// repetition for its effect's "10 or less life" read while P0's life goes 9, 10, 11, 12.
#[test]
fn two_frame_skips_the_effect_condition_of_a_trigger_the_period_never_fires() {
    use engine::analysis::repetition_delta::two_frame;
    use engine::analysis::resource::functioning_comparator_seats_for_tests;
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let (mut runner, altar, gravecrawler) = altar_board_at("Zulaport Cutthroat", &[9, 20], db);
    let spawn = place(runner.state_mut(), P0, "Spawn of Mayhem", db);
    let mut frames = vec![runner.state().clone()];
    for _ in 0..3 {
        altar_cycle(&mut runner, altar, gravecrawler);
        frames.push(runner.state().clone());
    }
    assert_eq!(
        frames.iter().map(|s| s.players[0].life).collect::<Vec<_>>(),
        vec![9, 10, 11, 12],
        "reach: P0's life crosses 10"
    );
    assert!(
        functioning_comparator_seats_for_tests(&frames[0])
            .iter()
            .any(|(source, _)| *source == spawn),
        "reach: the board reads Spawn of Mayhem's effect condition"
    );
    assert_eq!(two_frame([&frames[0], &frames[1], &frames[2]]), None);
    assert_eq!(two_frame([&frames[1], &frames[2], &frames[3]]), None);
}

/// P0's priority frames before each of three repetitions of `repetition` on `runner`, after one
/// unmeasured repetition (`certify` refuses a pair measured from a scenario's built state).
fn frames_after_warm_up(
    runner: &mut GameRunner,
    mut repetition: impl FnMut(&mut GameRunner),
) -> [GameState; 3] {
    repetition(runner);
    let s0 = runner.state().clone();
    repetition(runner);
    let s1 = runner.state().clone();
    repetition(runner);
    [s0, s1, runner.state().clone()]
}

fn p0_lives(frames: &[GameState; 3]) -> [i32; 3] {
    frames.each_ref().map(|s| s.players[0].life)
}

/// `first_breakpoint` from the third frame, once the three certify, with the offset pairs its
/// crossing reads tested.
fn read_breakpoint(frames: &[GameState; 3], horizon: u32) -> (Option<u32>, u64) {
    use engine::analysis::repetition_delta::{certify, first_breakpoint};
    let [s0, s1, s2] = frames;
    let before = perf_counters::period_batch_counters();
    let delta = certify([s0, s1, s2], GameState::clone, P0).expect("reach: certified");
    let breakpoint = first_breakpoint(&delta, s2, horizon);
    let pairs = perf_counters::period_batch_counters()
        .since(before)
        .pairs_tested;
    (breakpoint, pairs)
}

/// `first_breakpoint` from the third frame, once the three certify; reading every watch at
/// every boundary over one offset pair per boundary names the same.
fn breakpoint_from(frames: &[GameState; 3], horizon: u32) -> Option<u32> {
    let (indexed, _) = read_breakpoint(frames, horizon);
    let (dense, _) = {
        let _dense = engine::analysis::repetition_delta::DenseBreakpointReading::enter();
        read_breakpoint(frames, horizon)
    };
    assert_eq!(
        indexed, dense,
        "the dense reading names the indexed breakpoint"
    );
    indexed
}

/// CR 733.2a: Spike Feeder's gain beside Archangel of Thune and up to three Grizzly Bears leaves
/// Spike Feeder's counters where they were and raises every other creature's toughness and P0's
/// life, so no breakpoint lies within 100; the dense reading tests more offset pairs to say so.
#[test]
fn the_feeder_board_names_no_breakpoint_either_way() {
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    for bears in 0..=3 {
        let frames = feeder_frames(20, &vec!["Grizzly Bears"; bears], &[], db);
        let (indexed, distinct) = read_breakpoint(&frames, 100);
        let (dense, every) = {
            let _dense = engine::analysis::repetition_delta::DenseBreakpointReading::enter();
            read_breakpoint(&frames, 100)
        };
        assert_eq!((indexed, dense), (None, None), "{bears} Bears");
        assert!(
            distinct > 0 && every > distinct,
            "{bears} Bears: {distinct} vs {every}"
        );
    }
}

/// Spike Feeder ("Remove a +1/+1 counter from this creature: You gain 2 life.", two +1/+1
/// counters) and Archangel of Thune ("Whenever you gain life, put a +1/+1 counter on each
/// creature you control.") on P0 in its main phase with `p0` beside them and `p1` on P1, P0 at
/// `life`; the frames of Spike Feeder's life gain.
fn feeder_frames(life: i32, p0: &[&str], p1: &[&str], db: &CardDatabase) -> [GameState; 3] {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, life);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    for name in ["Archangel of Thune"].iter().chain(p0) {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    for name in p1 {
        scenario.add_real_card(P1, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&feeder)
        .expect("Spike Feeder")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 2);
    let index = runner.state().objects[&feeder]
        .abilities
        .iter()
        .position(|a| {
            a.kind == AbilityKind::Activated && matches!(*a.effect, Effect::GainLife { .. })
        })
        .expect("Spike Feeder's life gain");
    frames_after_warm_up(&mut runner, |runner| {
        activate(runner, feeder, index);
        settle(runner, &|_| 0);
    })
}

/// CR 704.5a + CR 614.1a: Basalt Monolith ("{T}: Add {C}{C}{C}." / "{3}: Untap this artifact.")
/// enchanted by Power Artifact, with Burning-Tree Shaman ("Whenever a player activates an
/// ability that isn't a mana ability, this creature deals 1 damage to that player.") on P1,
/// costs P0 1 life a repetition until Angel's Grace ("Until end of turn, damage that would
/// reduce your life total to less than 1 reduces it to 1 instead.") holds it at 1, where the
/// repetition's damage no longer takes the life it took.
#[test]
fn a_floor_that_changes_the_commands_is_a_breakpoint() {
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let frames_from = |life: i32| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, life);
        let basalt = scenario.add_real_card(P0, "Basalt Monolith", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        let grace = scenario.add_real_card(P0, "Angel's Grace", Zone::Hand, db);
        scenario.add_real_card(P1, "Burning-Tree Shaman", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let power = place(runner.state_mut(), P0, "Power Artifact", db);
        attach_to(runner.state_mut(), power, basalt);
        cast(&mut runner, grace, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &|_| 0);
        let mana = ability(runner.state(), basalt, true);
        let untap = ability(runner.state(), basalt, false);
        let repetition = |runner: &mut GameRunner| {
            for index in [mana, untap] {
                activate(runner, basalt, index);
                settle(runner, &|_| 0);
            }
        };
        // The first repetition journals Angel's Grace's one-time cast-stamp clear, so the
        // measured repetitions start one repetition later.
        repetition(&mut runner);
        frames_after_warm_up(&mut runner, repetition)
    };
    let near = frames_from(5);
    assert_eq!(p0_lives(&near), [3, 2, 1]);
    assert_eq!(breakpoint_from(&near, 100), Some(1));
    let far = frames_from(20);
    assert_eq!(p0_lives(&far), [18, 17, 16]);
    assert_eq!(breakpoint_from(&far, 100), Some(16));
}

/// CR 704.5a: beside Burning-Tree Shaman and P1's Harsh Mentor ("Whenever an opponent activates
/// an ability of an artifact, creature, or land on the battlefield, if it isn't a mana ability,
/// this creature deals 2 damage to that player.") each repetition takes P0 down 3 before Spike
/// Feeder's gain, so P0 dies inside the repetition that starts at 3.
#[test]
fn an_in_repetition_dip_is_charged() {
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let near = feeder_frames(9, &["Burning-Tree Shaman"], &["Harsh Mentor"], db);
    assert_eq!(p0_lives(&near), [8, 7, 6]);
    assert_eq!(breakpoint_from(&near, 100), Some(4));
    let far = feeder_frames(21, &["Burning-Tree Shaman"], &["Harsh Mentor"], db);
    assert_eq!(p0_lives(&far), [20, 19, 18]);
    assert_eq!(breakpoint_from(&far, 100), Some(16));
}

/// CR 614.1a: Phial of Galadriel ("If you would gain life while you have 5 or less life, you
/// gain twice that much life instead.") reads P0's life when Spike Feeder's gain resolves, after
/// Harsh Mentor's and Burning-Tree Shaman's damage, so its read first answers at the repetition
/// whose dip reaches 5, before the dip reaches 0.
#[test]
fn a_comparator_crossing_inside_a_repetition_is_a_breakpoint() {
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let p0 = ["Phial of Galadriel", "Burning-Tree Shaman"];
    let near = feeder_frames(14, &p0, &["Harsh Mentor"], db);
    assert_eq!(p0_lives(&near), [13, 12, 11]);
    assert_eq!(breakpoint_from(&near, 100), Some(4));
    let far = feeder_frames(21, &p0, &["Harsh Mentor"], db);
    assert_eq!(p0_lives(&far), [20, 19, 18]);
    assert_eq!(breakpoint_from(&far, 100), Some(11));
}

/// CR 614.1a: with no damage beside them, Spike Feeder's gain raises P0's life, so Phial of
/// Galadriel's "5 or less life" read never changes its answer.
#[test]
fn a_rising_life_total_crosses_no_read() {
    use engine::analysis::resource::functioning_comparator_seats_for_tests;
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let frames = feeder_frames(21, &["Phial of Galadriel"], &[], db);
    assert_eq!(p0_lives(&frames), [23, 25, 27]);
    let phial = frames[2]
        .battlefield
        .iter()
        .copied()
        .find(|id| frames[2].objects[id].name == "Phial of Galadriel")
        .expect("Phial");
    assert_eq!(
        functioning_comparator_seats_for_tests(&frames[2])
            .into_iter()
            .filter(|(source, _)| *source == phial)
            .collect::<Vec<_>>(),
        vec![(phial, None), (phial, None)]
    );
    assert_eq!(breakpoint_from(&frames, 100), None);
}

/// CR 604.1: Angelic Arbiter's "Each opponent who cast a spell this turn can't attack with
/// creatures." reads a history the query cannot state, so a segment beside it ends at once.
#[test]
fn an_unstated_read_ends_the_segment_at_once() {
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let frames = feeder_frames(20, &[], &["Angelic Arbiter"], db);
    assert_eq!(breakpoint_from(&frames, 100), Some(1));
}

/// CR 704.5f + CR 118.3: Walking Ballista ("Remove a +1/+1 counter from this creature: It deals 1
/// damage to any target.", a 0/0 with eight counters) aimed at P1 dies at the repetition that
/// removes its last counter, before its counters run short and before P1's life runs out.
#[test]
fn survival_precedes_the_spend_pool() {
    let mut board = in_step_hand("Walking Ballista", 8, &[], (20, 20), ping_ability)(
        LoopDetectionMode::Interactive,
    );
    for _ in 0..2000 {
        if is_offer(board.runner.state()) {
            break;
        }
        (board.step)(&mut board.runner).expect("the board's next action");
    }
    assert!(
        is_offer(board.runner.state()),
        "reach: the period is offered"
    );
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    let _every = engine::game::period_batch::PerformEveryRepetition::enter();
    take_recorded(board.runner.state_mut(), 3);
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(captures.len(), 3);
    let frames = [0, 1, 2].map(|at| captures[at].start.clone());
    let ballista = frames[2]
        .battlefield
        .iter()
        .copied()
        .find(|id| frames[2].objects[id].name == "Walking Ballista")
        .expect("Walking Ballista");
    let counters = frames[2].objects[&ballista].counters(Reader::Outside)[&CounterType::Plus1Plus1];
    assert!(
        counters < 20,
        "reach: the counters run out before P1's life"
    );
    assert_eq!(breakpoint_from(&frames, 100), Some(counters));
}

/// CR 118.3 + CR 704.5f: beside two Glorious Anthems ("Creatures you control get +1/+1.") Walking
/// Ballista stays a 2/2 after its last counter is removed, so it survives: the breakpoint is the
/// first repetition whose counter cost its controller cannot pay.
#[test]
fn the_spend_pool_precedes_an_anthem_held_survival() {
    let mut board = in_step_hand(
        "Walking Ballista",
        8,
        &[("Glorious Anthem", 2)],
        (20, 20),
        ping_ability,
    )(LoopDetectionMode::Interactive);
    for _ in 0..2000 {
        if is_offer(board.runner.state()) {
            break;
        }
        (board.step)(&mut board.runner).expect("the board's next action");
    }
    assert!(
        is_offer(board.runner.state()),
        "reach: the period is offered"
    );
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    let _every = engine::game::period_batch::PerformEveryRepetition::enter();
    take_recorded(board.runner.state_mut(), 3);
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(captures.len(), 3);
    let frames = [0, 1, 2].map(|at| captures[at].start.clone());
    let ballista = frames[2]
        .battlefield
        .iter()
        .copied()
        .find(|id| frames[2].objects[id].name == "Walking Ballista")
        .expect("Walking Ballista");
    let counters = frames[2].objects[&ballista].counters(Reader::Outside)[&CounterType::Plus1Plus1];
    assert!(
        counters < 20,
        "reach: the counters run out before P1's life"
    );
    assert_eq!(breakpoint_from(&frames, 100), Some(counters + 1));
}

/// CR 122.1f + CR 102.3: Viridian Betrayers ("This creature has infect as long as an opponent is
/// poisoned.") on P0 of four seats has infect when any one opponent has a poison counter, and not
/// when only its controller has one.
#[test]
fn an_opponent_with_a_poison_counter_is_poisoned() {
    let db = shared_card_db().expect("the checked-in fixture holds Viridian Betrayers");
    let infect_with_poison_on = |seat: usize| {
        let mut scenario = GameScenario::new_n_player(4, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let betrayers = scenario.add_real_card(P0, "Viridian Betrayers", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.state_mut().players[seat].poison_counters = 1;
        engine::game::layers::mark_layers_full(runner.state_mut());
        runner.act(GameAction::PassPriority).expect("P0 passes");
        runner.state().objects[&betrayers].has_keyword(&Keyword::Infect)
    };
    assert_eq!(
        [2, 3, 0].map(infect_with_poison_on),
        [true, true, false],
        "the poison counter on P2, on P3, on P0"
    );
}

/// The Altar + Gravecrawler board with `payoffs` at its offer, asserted to certify from its first
/// two captured repetitions with nothing left differing when the slice is re-applied.
fn certified_altar_offer(payoffs: &[&str]) -> GameState {
    use engine::analysis::repetition_delta::{certify, condition_two_residual_for_tests};
    let runner = altar_payoffs_offered(payoffs).expect("the checked-in fixture holds every card");
    let offer = runner.state().clone();
    let frames = captured_frames(&mut GameRunner::from_state(offer.clone()), 2);
    let frames = [&frames[0], &frames[1], &frames[2]];
    let residual: Vec<String> = condition_two_residual_for_tests(frames, GameState::clone, P0)
        .expect("the repetitions measure and re-apply")
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(residual, Vec::<String>::new(), "{payoffs:?}");
    assert!(
        certify(frames, GameState::clone, P0).is_some(),
        "{payoffs:?}"
    );
    offer
}

/// CR 603.10a + CR 608.2h + CR 700.4: Zulaport Cutthroat ("Whenever this creature or another
/// creature you control dies, each opponent loses 1 life and you gain 1 life.") looks back at each
/// sacrificed Gravecrawler, so its Altar period certifies and a take of 6 applies the repetitions
/// past the three it measures (CR 119.3).
#[test]
fn a_zulaport_altar_take_applies_its_middle_repetitions() {
    let offer = certified_altar_offer(&["Zulaport Cutthroat"]);
    assert_eq!(lives(&offer), [21, 19], "reach: the offer");
    let (taken, counted) = take_both_ways(&offer, 6);
    assert_eq!(counted.applied, 3);
    assert_eq!(lives(&taken), [27, 13]);
}

/// CR 603.6a + CR 701.17a + CR 701.17b: Liliana the Repentant ("Whenever another creature or
/// planeswalker you control enters, mill two cards.") mills two a repetition; the take applies
/// only the repetitions the library left after the measured pair can supply, and mills no more
/// than the library holds.
#[test]
fn a_liliana_altar_take_applies_the_repetitions_its_library_supplies() {
    let offer = certified_altar_offer(&["Liliana the Repentant"]);
    let player = &offer.players[0];
    let (library, graveyard) = (player.library.len(), player.graveyard.len());
    assert_eq!(library, 8, "reach: the offer's library");
    let (taken, counted) = take_both_ways(&offer, 6);
    assert_eq!(counted.applied, 2);
    assert_eq!(taken.players[0].library.len(), 0);
    assert_eq!(taken.players[0].graveyard.len(), graveyard + 8);
    assert_eq!(lives(&taken), lives(&offer));
}

/// CR 119.3 + CR 608.2h: Aetherflux Reservoir ("Whenever you cast a spell, you gain 1 life for
/// each spell you've cast this turn.") gains one more each Gravecrawler cast, and each cast's exit
/// from the stack captures last known information; one and two Reservoirs certify, and a take of 6
/// applies three repetitions.
#[test]
fn reservoir_altar_takes_apply_their_middle_repetitions() {
    for (payoffs, offered, life) in [
        (&["Genesis Chamber", "Aetherflux Reservoir"][..], 21, 48),
        (
            &[
                "Genesis Chamber",
                "Aetherflux Reservoir",
                "Aetherflux Reservoir",
            ][..],
            22,
            76,
        ),
    ] {
        let offer = certified_altar_offer(payoffs);
        assert_eq!(offer.players[0].life, offered, "reach: {payoffs:?}");
        let (taken, counted) = take_both_ways(&offer, 6);
        assert_eq!(counted.applied, 3, "{payoffs:?}");
        assert_eq!(taken.players[0].life, life, "{payoffs:?}");
    }
}

/// CR 614.1a + CR 616.1: Angel of Vitality and Heron of Hope ("If you would gain life, you gain
/// that much life plus 1 instead.") add one to each Reservoir gain, which condition 1 predicts;
/// Angel's "+2/+2 as long as you have 25 or more life" stops the stretch where the life crosses
/// 25. Boon Reflection ("If you would gain life, you gain twice that much life instead.") doubles
/// the rise, alone and beside Angel, and is never predicted.
#[test]
fn an_additive_life_gain_replacement_batches_and_a_doubling_one_does_not() {
    use engine::analysis::repetition_delta::probe_certification_for_tests;
    let reservoir = ["Genesis Chamber", "Aetherflux Reservoir"];
    for (replacer, applied) in [("Angel of Vitality", 1), ("Heron of Hope", 3)] {
        let offer = certified_altar_offer(&[&reservoir[..], &[replacer]].concat());
        assert_eq!(offer.players[0].life, 22, "reach: {replacer}");
        let (taken, counted) = take_both_ways(&offer, 6);
        assert_eq!(counted.applied, applied, "{replacer}");
        assert_eq!(taken.players[0].life, 55, "{replacer}");
    }
    for refusing in [
        &["Boon Reflection"][..],
        &["Angel of Vitality", "Boon Reflection"],
    ] {
        let payoffs = [&reservoir[..], refusing].concat();
        let runner = altar_payoffs_offered(&payoffs).expect("the fixture holds every card");
        let offer = runner.state().clone();
        let s = captured_frames(&mut GameRunner::from_state(offer.clone()), 2);
        let probe =
            probe_certification_for_tests([&s[0], &s[1], &s[2]], GameState::clone, P0, |_| {})
                .expect("one shape");
        assert!(!probe.condition_one, "{refusing:?}");
        let (_, counted) = take_both_ways(&offer, 6);
        assert_eq!(counted.applied, 0, "{refusing:?}");
    }
}

/// Ghostly Flicker's board at its offer: Arbor Adherent under Freed from the Real pays for each
/// Flicker on Archaeomancer and Flourishing Hunter, beside Ludevic's Abomination.
fn ghostly_flicker_offer() -> GameState {
    let db = shared_card_db().expect("the checked-in fixture holds the board");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let adherent = scenario.add_real_card(P0, "Arbor Adherent", Zone::Battlefield, db);
    for name in [
        "Archaeomancer",
        "Flourishing Hunter",
        "Ludevic's Abomination",
    ] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db);
    scenario.add_real_card(P1, "Swamp", Zone::Graveyard, db);
    for seat in [P0, P1] {
        for _ in 0..90 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let freed = place(runner.state_mut(), P0, "Freed from the Real", db);
    attach_to(runner.state_mut(), freed, adherent);
    let untap = runner.state().objects[&freed]
        .abilities
        .iter()
        .rposition(|a| a.kind == AbilityKind::Activated)
        .expect("Freed from the Real's untap");
    let x_mana = runner.state().objects[&adherent]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, a)| a.kind == AbilityKind::Activated && is_mana_ability(a))
        .map(|(i, _)| i)
        .nth(1)
        .expect("Arbor Adherent's X ability");
    for cycle in 0..14 {
        let state = runner.state();
        let (arch, hunter) = (
            on_battlefield(state, "Archaeomancer"),
            on_battlefield(state, "Flourishing Hunter"),
        );
        let flicker = state.players[0]
            .hand
            .iter()
            .copied()
            .find(|id| state.objects[id].name == "Ghostly Flicker")
            .expect("Archaeomancer returned Ghostly Flicker");
        let ids = [arch, hunter, flicker];
        let score = |action: &GameAction| {
            2 * names(&ids)(action)
                + i32::from(matches!(
                    action,
                    GameAction::ChooseManaColor {
                        choice: ManaChoice::SingleColor(ManaType::Blue),
                        ..
                    }
                ))
        };
        let steps: [&dyn Fn(&mut GameRunner); 3] = [
            &|r| activate(r, adherent, x_mana),
            &|r| cast(r, flicker, vec![arch, hunter], CastPaymentMode::Auto),
            &|r| activate(r, freed, untap),
        ];
        for step in steps {
            if is_offer(runner.state()) {
                act(&mut runner, GameAction::DeclineShortcut);
                settle(&mut runner, &score);
            }
            step(&mut runner);
            settle(&mut runner, &score);
        }
        if is_offer(runner.state()) && cycle >= 1 {
            break;
        }
    }
    assert!(is_offer(runner.state()), "reach: the period is offered");
    runner.state().clone()
}

/// CR 608.2c + CR 400.7j + CR 733.2a: Ghostly Flicker ("Exile two target artifacts, creatures,
/// and/or lands you control, then return those cards to the battlefield under your control.") on
/// Archaeomancer ("When this creature enters, return target instant or sorcery card from your
/// graveyard to your hand.") and Flourishing Hunter ("When this creature enters, you gain life
/// equal to the greatest toughness among other creatures you control."), paid from Arbor Adherent
/// ("{T}: Add one mana of any color." and "{T}: Add X mana of any one color, where X is the
/// greatest toughness among other creatures you control.") untapped by Freed from the Real ("{U}:
/// Untap enchanted creature."). Ludevic's Abomination's 13 toughness is both reads' greatest, so a
/// repetition gains 13 life and floats 13 - 3 - 1 = 9 mana. "Those cards" is the tracked set each
/// Flicker publishes, journaled with the repetition, so the period certifies with nothing left
/// differing; every repetition reads an extremum, so a take of 8 performs each one.
#[test]
fn a_ghostly_flicker_period_journals_its_tracked_set_and_certifies() {
    use engine::analysis::repetition_delta::{
        certify, condition_two_residual_for_tests, slice_between,
    };
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
    let offer = ghostly_flicker_offer();
    let s = captured_frames(&mut GameRunner::from_state(offer.clone()), 2);
    let frames = [&s[0], &s[1], &s[2]];
    for pair in s.windows(2) {
        assert_eq!(
            pair[1].players[0].life - pair[0].players[0].life,
            13,
            "reach: Flourishing Hunter re-enters each repetition"
        );
    }
    let residual: Vec<String> = condition_two_residual_for_tests(frames, GameState::clone, P0)
        .expect("the repetitions measure and re-apply")
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(residual, Vec::<String>::new());
    assert!(certify(frames, GameState::clone, P0).is_some());
    let (arch, hunter) = (
        on_battlefield(&offer, "Archaeomancer"),
        on_battlefield(&offer, "Flourishing Hunter"),
    );
    for pair in s.windows(2) {
        let slice = slice_between(&pair[0], &pair[1]).expect("one turn");
        assert!(
            slice.entries.iter().any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::LedgerEdit(command))
                    if matches!(
                        &command.edit,
                        ResolvedLedgerEdit::TrackedSet { resulting, .. }
                            if resulting.members.as_ref().is_some_and(|members| {
                                members.contains(&arch) && members.contains(&hunter)
                            })
                    )
            )),
            "reach: the repetition journals the exiled pair as a tracked set"
        );
    }

    let (taken, counted) = take_both_ways(&offer, 8);
    assert_eq!(counted.applied, 0);
    assert_eq!(taken.players[0].life, offer.players[0].life + 104);
    assert_eq!(
        taken.players[0].mana_pool.total(),
        offer.players[0].mana_pool.total() + 72
    );
}

/// The object named `name` on the battlefield.
fn on_battlefield(state: &GameState, name: &str) -> ObjectId {
    state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == name)
        .unwrap_or_else(|| panic!("{name} on the battlefield"))
}

/// Phyrexian Altar, Gravecrawler, Zulaport Cutthroat, Ajani's Pridemate ("Whenever you gain life,
/// put a +1/+1 counter on this creature.") and Ludevic's Abomination ("Trample", 13/13) beside Arbor
/// Adherent ("{T}: Add X mana of any one color, where X is the greatest toughness among other
/// creatures you control.") under Freed from the Real ("{U}: Untap enchanted creature."), P1 at
/// 200; each cycle taps Adherent for X, casts Gravecrawler, untaps Adherent and sacrifices
/// Gravecrawler, driven to its offer.
fn arbor_adherent_offer() -> GameState {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    let adherent = scenario.add_real_card(P0, "Arbor Adherent", Zone::Battlefield, db);
    for name in [
        "Walking Corpse",
        "Swamp",
        "Zulaport Cutthroat",
        "Ajani's Pridemate",
        "Ludevic's Abomination",
    ] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    scenario.with_life(P1, 200);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let freed = place(runner.state_mut(), P0, "Freed from the Real", db);
    attach_to(runner.state_mut(), freed, adherent);
    let abilities = &runner.state().objects[&freed].abilities;
    let untap = abilities
        .iter()
        .rposition(|a| a.kind == AbilityKind::Activated)
        .expect("Freed's untap");
    let x_mana = adherent_x_ability(runner.state(), adherent);
    let sacrifice = ability(runner.state(), altar, true);
    let paying = |color: ManaType| {
        move |action: &GameAction| 2 * names(&[gravecrawler])(action) + chooses_color(color)(action)
    };
    let (blue, black) = (paying(ManaType::Blue), paying(ManaType::Black));
    for cycle in 0..10 {
        let steps: [Step; 4] = [
            (&|r| activate(r, adherent, x_mana), &blue),
            (
                &|r| cast(r, gravecrawler, vec![], CastPaymentMode::Auto),
                &black,
            ),
            (&|r| activate(r, freed, untap), &blue),
            (&|r| activate(r, altar, sacrifice), &black),
        ];
        for (step, score) in steps {
            step(&mut runner);
            settle(&mut runner, score);
            if is_offer(runner.state()) {
                if cycle >= 1 {
                    return runner.state().clone();
                }
                act(&mut runner, GameAction::DeclineShortcut);
                settle(&mut runner, score);
            }
        }
    }
    panic!("no offer in ten cycles");
}

type Step<'a> = (&'a dyn Fn(&mut GameRunner), &'a dyn Fn(&GameAction) -> i32);

/// Arbor Adherent's "{T}: Add X mana …", its second mana ability.
fn adherent_x_ability(state: &GameState, adherent: ObjectId) -> usize {
    state.objects[&adherent]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, a)| a.kind == AbilityKind::Activated && is_mana_ability(a))
        .map(|(index, _)| index)
        .nth(1)
        .expect("Adherent's X ability")
}

/// CR 106.4 + CR 605.3b + CR 608.2h: Arbor Adherent's X is answered once, when its ability
/// resolves, and the Abomination's 13 holds it until Pridemate's toughness, one counter higher each
/// repetition, passes 13. A measured repetition that evaluates a greatest toughness is never
/// applied in closed form, so the take adds each repetition's own X.
#[test]
fn an_extremum_read_inside_a_measured_repetition_performs_the_take() {
    let offer = arbor_adherent_offer();
    let pridemate = on_battlefield(&offer, "Ajani's Pridemate");
    assert_eq!(
        offer.players[0].mana_pool.total(),
        25,
        "reach: the offer's pool"
    );
    assert_eq!(lives(&offer), [22, 198], "reach: the offer's lives");
    assert_eq!(
        offer.objects[&pridemate].toughness(Reader::Outside),
        Some(4),
        "reach: Pridemate"
    );
    let (taken, _) = take_both_ways(&offer, 20);
    assert_eq!(taken.players[0].mana_pool.total(), 320);
    assert_eq!(lives(&taken), [42, 178]);
}

/// CR 106.7 + CR 608.2h: tapping Spinerock Knoll for {R} asks what it could produce, and its
/// "{R}, {T}: You may play the exiled card without paying its mana cost if an opponent was dealt 7
/// or more damage this turn." would add no mana, so its greatest-damage gate is not read.
#[test]
fn a_gate_on_an_ability_that_adds_no_mana_is_not_read_for_mana() {
    use engine::types::ability::AbilityCondition;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let knoll = scenario
        .add_land_from_oracle(
            P0,
            "Spinerock Knoll",
            "Hideaway 4 (When this land enters, look at the top four cards of your library, exile one face down, then put the rest on the bottom in a random order.)\nThis land enters tapped.\n{T}: Add {R}.\n{R}, {T}: You may play the exiled card without paying its mana cost if an opponent was dealt 7 or more damage this turn.",
        )
        .id();
    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&knoll].abilities.iter().any(|a| {
            a.kind == AbilityKind::Activated
                && !is_mana_ability(a)
                && matches!(a.condition, Some(AbilityCondition::QuantityCheck { .. }))
        }),
        "reach: the play ability's gate"
    );
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == knoll)
        .expect("Spinerock Knoll taps for mana");
    let pool = runner.state().players[0].mana_pool.total();
    let read = reads(|| {
        act(
            &mut runner,
            GameAction::TapLandForMana {
                selection,
                payment_mode: CastPaymentMode::Auto,
            },
        )
    });
    assert_eq!(runner.state().players[0].mana_pool.total(), pool + 1);
    assert!(!read);
}

/// Every quantity expression of a fixture card whose serialized form names a `Max` or `Min`
/// aggregate, and every one naming `Sum`, with its card's name.
fn fixture_aggregate_quantities(
    aggregate: &[&str],
) -> Vec<(String, engine::types::ability::QuantityExpr)> {
    use engine::types::ability::QuantityExpr;
    use serde_json::Value;
    fn collect(value: &Value, aggregate: &[&str], out: &mut Vec<QuantityExpr>) {
        match value {
            Value::Object(map) => {
                let text = value.to_string();
                let names = aggregate
                    .iter()
                    .any(|function| text.contains(&format!("\"{function}\"")));
                if names && map.contains_key("type") {
                    if let Ok(expr) = serde_json::from_value::<QuantityExpr>(value.clone()) {
                        if !matches!(expr, QuantityExpr::Fixed { .. }) {
                            out.push(expr);
                            return;
                        }
                    }
                }
                map.values()
                    .for_each(|inner| collect(inner, aggregate, out));
            }
            Value::Array(items) => items.iter().for_each(|item| collect(item, aggregate, out)),
            _ => {}
        }
    }
    let export: serde_json::Map<String, Value> = serde_json::from_reader(
        engine::database::integration_fixture::reader().expect("the fixture reads"),
    )
    .expect("the fixture parses");
    let mut found = Vec::new();
    for card in export.values() {
        let name = card["name"].as_str().expect("a card name").to_string();
        let mut exprs = Vec::new();
        collect(card, aggregate, &mut exprs);
        found.extend(exprs.into_iter().map(|expr| (name.clone(), expr)));
    }
    found
}

/// `name` on P0's battlefield beside Walking Corpse (2/2), with Ludevic's Abomination (13/13) on
/// P1's; the board and the card.
fn quantity_board(name: &str) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let card = scenario.add_real_card(P0, name, Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Ludevic's Abomination", Zone::Battlefield, db);
    (scenario.build(), card)
}

/// Every greatest or least a fixture card's quantity names is noted when it is resolved, whether
/// it reduces over objects or over players; a total (Betor, Kin to All's "if creatures you control
/// have total toughness 10 or greater") is not.
#[test]
fn every_fixture_extremum_quantity_notes_its_read() {
    use engine::game::{extremum::record_extremum_reads, quantity::resolve_quantity};
    let extremums = fixture_aggregate_quantities(&["Max", "Min"]);
    let mut unread = Vec::new();
    for (name, expr) in &extremums {
        let (runner, card) = quantity_board(name);
        let (_, read) = record_extremum_reads(|| resolve_quantity(runner.state(), expr, P0, card));
        if !read {
            unread.push(format!("{name}: {expr:?}"));
        }
    }
    assert_eq!(unread, Vec::<String>::new());
    let readers: BTreeSet<&str> = extremums.iter().map(|(name, _)| name.as_str()).collect();
    for name in [
        "Arbor Adherent",
        "Rishkar's Expertise",
        "Thought Sponge",
        "Flourishing Hunter",
        "Malignus",
    ] {
        assert!(readers.contains(name), "reach: {name} in {readers:?}");
    }

    let totals: Vec<_> = fixture_aggregate_quantities(&["Sum"])
        .into_iter()
        .filter(|(name, _)| name == "Betor, Kin to All")
        .collect();
    assert!(!totals.is_empty(), "reach: Betor's total");
    for (name, expr) in &totals {
        let (runner, card) = quantity_board(name);
        let (total, read) =
            record_extremum_reads(|| resolve_quantity(runner.state(), expr, P0, card));
        assert!(!read, "{expr:?}");
        // Betor (5/7) and Walking Corpse (2/2).
        assert_eq!(total, 9, "{expr:?}");
    }
}

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

/// Whether `run` evaluated a greatest or least outside a layer pass.
fn reads(run: impl FnOnce()) -> bool {
    engine::game::extremum::record_extremum_reads(run).1
}

/// CR 608.2h + CR 613.1: the one source of an extremum read is the evaluation, whatever carries
/// it: a spell (Rishkar's Expertise, "Draw cards equal to the greatest power among creatures you
/// control."), an entering permanent's own replacement (Thought Sponge, "This creature enters with
/// a number of +1/+1 counters on it equal to the greatest number of cards an opponent has drawn
/// this turn.", CR 614.1c), a trigger (Flourishing Hunter, "When this creature enters, you gain life
/// equal to the greatest toughness among other creatures you control.", CR 603.6a) and a mana
/// ability (Arbor Adherent); Cactus Preserve's "{T}: Add one mana of any type that a land you
/// control could produce." reads none, and the layers re-settling Malignus ("Malignus's power and
/// toughness are each equal to half the highest life total among your opponents, rounded up.")
/// are not one.
#[test]
fn an_extremum_read_is_noted_at_its_evaluation() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let board = |hand: &str, pool: Vec<ManaUnit>| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let card = scenario.add_real_card(P0, hand, Zone::Hand, db);
        scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
        scenario.add_vanilla(P0, 3, 5);
        for _ in 0..10 {
            scenario.add_real_card(P0, "Swamp", Zone::Library, db);
        }
        scenario.with_mana_pool(P0, pool);
        (scenario.build(), card)
    };
    let pass = |_: &GameAction| 0;

    let (mut runner, expertise) = board("Rishkar's Expertise", mana(ManaType::Green, 6));
    let hand = runner.state().players[0].hand.len();
    let spell = reads(|| {
        cast(&mut runner, expertise, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &pass);
    });
    assert_eq!(runner.state().players[0].hand.len(), hand - 1 + 3);

    let (mut runner, sponge) = board("Thought Sponge", mana(ManaType::Blue, 4));
    runner.state_mut().players[1].cards_drawn_this_turn = 2;
    let replacement = reads(|| {
        cast(&mut runner, sponge, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &pass);
    });
    assert_eq!(
        runner.state().objects[&sponge]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );

    let (mut runner, hunter) = board("Flourishing Hunter", mana(ManaType::Green, 6));
    let life = runner.state().players[0].life;
    let trigger = reads(|| {
        cast(&mut runner, hunter, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &pass);
    });
    assert_eq!(runner.state().players[0].life, life + 5);

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cactus = scenario.add_real_card(P0, "Cactus Preserve", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let adherent = scenario.add_real_card(P0, "Arbor Adherent", Zone::Battlefield, db);
    scenario.add_vanilla(P0, 3, 5);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&cactus)
        .expect("Cactus")
        .tapped = false;
    let green = chooses_color(ManaType::Green);
    let pool = |runner: &GameRunner| runner.state().players[0].mana_pool.total();
    let (start, index) = (pool(&runner), ability(runner.state(), cactus, true));
    let one_mana = reads(|| {
        activate(&mut runner, cactus, index);
        settle(&mut runner, &green);
    });
    assert_eq!(pool(&runner), start + 1);
    let index = adherent_x_ability(runner.state(), adherent);
    let x_mana = reads(|| {
        activate(&mut runner, adherent, index);
        settle(&mut runner, &green);
    });
    assert_eq!(pool(&runner), start + 1 + 5);

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let malignus = scenario.add_real_card(P0, "Malignus", Zone::Battlefield, db);
    let bolt = scenario.add_bolt_to_hand(P0);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
    let mut runner = scenario.build();
    engine::game::layers::mark_layers_full(runner.state_mut());
    let at_p1 = |action: &GameAction| {
        i32::from(matches!(
            action,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1))
            }
        ))
    };
    let layers = reads(|| {
        cast(&mut runner, bolt, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &at_p1);
    });
    assert_eq!(
        runner.state().players[1].life,
        17,
        "reach: Lightning Bolt hit P1"
    );
    assert_eq!(
        runner.state().objects[&malignus].power(Reader::Outside),
        Some(9)
    );

    assert_eq!(
        [spell, replacement, trigger, one_mana, x_mana, layers],
        [true, true, true, false, true, false],
        "[spell, replacement, trigger, one mana, X mana, layers]"
    );
}

/// CR 701.39a: an extremum-chosen object is a read. Aven Tactician ("Flying / When this creature
/// enters, bolster 1. (Choose a creature with the least toughness among creatures you control and
/// put a +1/+1 counter on it.)") enters beside Walking Corpse (2/2) and a 3/5.
#[test]
fn a_bolster_recipient_is_an_extremum_read() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tactician = scenario.add_real_card(P0, "Aven Tactician", Zone::Hand, db);
    let corpse = scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let vanilla = scenario.add_vanilla(P0, 3, 5);
    scenario.with_mana_pool(P0, mana(ManaType::White, 5));
    let mut runner = scenario.build();
    let read = reads(|| {
        cast(&mut runner, tactician, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &|_: &GameAction| 0);
    });
    let counters = |id: ObjectId| {
        runner.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
    };
    assert_eq!(
        [counters(corpse), counters(vanilla), counters(tactician)],
        [Some(1), None, None],
        "reach: Walking Corpse, the least toughness, was bolstered"
    );
    assert!(read);
}

/// CR 102.1 + CR 800.4: "the highest speed among players" ranges over the players still in the
/// game, so a departed player's higher speed leaves the remaining highest matching.
#[test]
fn the_highest_speed_is_among_the_players_in_the_game() {
    use engine::game::effects::matches_player_scope;
    use engine::game::extremum::record_extremum_reads;
    use engine::game::quantity::resolve_quantity;
    use engine::types::ability::{PlayerFilter, QuantityExpr, QuantityRef};
    let count = QuantityExpr::Ref {
        qty: QuantityRef::PlayerCount {
            filter: PlayerFilter::HighestSpeed,
        },
    };
    let board = |p2_eliminated: bool| {
        let mut runner = GameScenario::new_n_player(3, 0).build();
        for player in runner.state_mut().players.iter_mut() {
            player.speed = Some([2, 1, 4][usize::from(player.id.0)]);
            player.is_eliminated = p2_eliminated && player.id == P2;
        }
        runner
    };
    let reading = |runner: &GameRunner| {
        let state = runner.state();
        let (count, read) =
            record_extremum_reads(|| resolve_quantity(state, &count, P0, ObjectId(0)));
        let matches = [P0, P1, P2].map(|player| {
            matches_player_scope(state, player, &PlayerFilter::HighestSpeed, P0, ObjectId(0))
        });
        (count, read, matches)
    };
    assert_eq!(
        reading(&board(false)),
        (1, true, [false, false, true]),
        "reach: P2's speed is read while P2 is in the game"
    );
    assert_eq!(reading(&board(true)), (1, true, [true, false, false]));
}

/// The Altar + Gravecrawler board with `p0` placed under P0 and `p1` under P1, each seat's library
/// `libraries` top first, at the board's warm-up frames.
fn altar_frames(p0: &[&str], p1: &[&str], libraries: [&[&str]; 2]) -> [GameState; 3] {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    for name in ["Walking Corpse", "Swamp"].iter().chain(p0) {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    for name in p1 {
        scenario.add_real_card(P1, name, Zone::Battlefield, db);
    }
    for (seat, library) in [P0, P1].into_iter().zip(libraries) {
        for name in library {
            scenario.add_real_card(seat, name, Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    frames_after_warm_up(&mut runner, |r| altar_cycle(r, altar, gravecrawler))
}

fn controlled(state: &GameState, player: PlayerId, core: CoreType) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[*id];
            object.controller == player && object.card_types.core_types.contains(&core)
        })
        .count()
}

const SWAMPS: [&str; 10] = ["Swamp"; 10];

/// CR 111.10b + CR 611.3a: Samwise Gamgee ("Whenever another nontoken creature you control
/// enters, create a Food token.") makes a Food each Gravecrawler entry, and Shimmer Dragon's "As
/// long as you control four or more artifacts, this creature has hexproof." first answers true
/// inside the second measured repetition; three Ornithoppers hold it true throughout.
#[test]
fn a_food_count_crossing_inside_the_measured_pair_is_the_first_breakpoint() {
    for (ornithopters, artifacts, breakpoint) in [(0, [2, 3, 4], Some(1)), (3, [5, 6, 7], None)] {
        let p0 = [
            &["Samwise Gamgee", "Shimmer Dragon"][..],
            &["Ornithopter"; 3][..ornithopters],
        ]
        .concat();
        let frames = altar_frames(&p0, &[], [&SWAMPS, &SWAMPS]);
        assert_eq!(
            frames
                .each_ref()
                .map(|s| controlled(s, P0, CoreType::Artifact)),
            artifacts,
            "reach: {ornithopters} Ornithopters"
        );
        assert_eq!(breakpoint_from(&frames, 100), breakpoint, "{ornithopters}");
    }
}

/// CR 120.3a + CR 614.1a + CR 704.5a: Spellshock ("Whenever a player casts a spell, this
/// enchantment deals 2 damage to that player.") dips P0 by 2 inside each repetition before
/// Zulaport Cutthroat returns 1. Phial of Galadriel's "If you would gain life while you have 5 or
/// less life, you gain twice that much life instead." first answers true at the dip, and without
/// Phial the dip to 0 ends the game before the gain.
#[test]
fn a_life_dip_inside_a_repetition_is_the_breakpoint() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    for (phial, life, lives, breakpoint) in [
        (true, 12, [11, 10, 9], Some(3)),
        (false, 11, [10, 9, 8], Some(7)),
    ] {
        let (mut runner, altar, gravecrawler) =
            altar_board_at("Zulaport Cutthroat", &[life, 20], db);
        if phial {
            place(runner.state_mut(), P0, "Phial of Galadriel", db);
        }
        place(runner.state_mut(), P0, "Spellshock", db);
        let frames = frames_after_warm_up(&mut runner, |r| altar_cycle(r, altar, gravecrawler));
        assert_eq!(p0_lives(&frames), lives, "reach: Phial {phial}");
        assert_eq!(breakpoint_from(&frames, 100), breakpoint, "Phial {phial}");
    }
}

/// CR 113.6b + CR 701.17a + CR 701.17b: Altar of the Brood ("Whenever another permanent you
/// control enters, each opponent mills a card.") mills P1's planted card in the third repetition;
/// Narcomoeba's trigger, Anger's static and Darksteel Colossus's replacement function from the
/// graveyard or on the move, Training Center's entry replacement does not, and a library of
/// Swamps runs out on the eighth.
#[test]
fn a_milled_card_or_an_exhausted_library_is_the_breakpoint() {
    for (planted, breakpoint) in [
        ("Narcomoeba", Some(3)),
        ("Anger", Some(3)),
        ("Darksteel Colossus", Some(3)),
        ("Training Center", Some(8)),
        ("Swamp", Some(8)),
    ] {
        let mut library = SWAMPS;
        library[5] = planted;
        let frames = altar_frames(&["Altar of the Brood"], &[], [&SWAMPS, &library]);
        assert_eq!(
            frames.each_ref().map(|s| s.players[1].library.len()),
            [9, 8, 7],
            "reach: {planted}"
        );
        assert_eq!(breakpoint_from(&frames, 100), breakpoint, "{planted}");
    }
}

/// CR 101.2 + CR 109.5: Ward of Bones ("Each opponent who controls more creatures than you can't
/// cast creature spells.") under P1 forbids P0's Gravecrawler once Genesis Chamber's Myr put P0
/// past P1's Grizzly Bears.
#[test]
fn a_per_player_prohibition_crossing_is_the_breakpoint() {
    for (bears, breakpoint) in [(5, Some(1)), (7, Some(3))] {
        let p1 = [&["Ward of Bones"][..], &vec!["Grizzly Bears"; bears][..]].concat();
        let frames = altar_frames(&["Genesis Chamber"], &p1, [&SWAMPS, &SWAMPS]);
        assert_eq!(
            frames
                .each_ref()
                .map(|s| controlled(s, P0, CoreType::Creature)),
            [2, 3, 4],
            "reach: {bears} Bears"
        );
        assert_eq!(breakpoint_from(&frames, 100), breakpoint, "{bears} Bears");
    }
}

/// The certified delta's growth leaf over `frames`.
fn leaf(frames: &[GameState; 3]) -> engine::analysis::repetition_delta::GrowthLeaf {
    let [s0, s1, s2] = frames;
    engine::analysis::repetition_delta::probe_certification_for_tests(
        [s0, s1, s2],
        GameState::clone,
        P0,
        |_| {},
    )
    .expect("one shape")
    .leaf
}

/// CR 119.3 + CR 704.5a: Rug of Smothering ("Whenever a player casts a spell, they lose 1 life for
/// each spell they've cast this turn.") takes one more life each repetition, so P0 at 40 reaches 0
/// on the sixth repetition from the third frame; beside Aetherflux Reservoir at 8, each loss
/// resolves before its equal gain and the eighth spell's loss ends the game.
#[test]
fn a_linear_life_series_reaches_its_breakpoint() {
    use engine::analysis::repetition_delta::GrowthLeaf;
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    for (payoffs, life, lives, horizon, breakpoint) in [
        (
            &["Genesis Chamber", "Rug of Smothering"][..],
            40,
            [39, 37, 34],
            100,
            Some(6),
        ),
        (
            &[
                "Genesis Chamber",
                "Aetherflux Reservoir",
                "Rug of Smothering",
            ][..],
            8,
            [8, 8, 8],
            20,
            Some(5),
        ),
    ] {
        let (mut runner, altar, gravecrawler) = altar_board(None, db);
        for payoff in payoffs {
            place(runner.state_mut(), P0, payoff, db);
        }
        runner.state_mut().players[0].life = life;
        let frames = frames_after_warm_up(&mut runner, |r| altar_cycle(r, altar, gravecrawler));
        assert_eq!(p0_lives(&frames), lives, "reach: {payoffs:?}");
        assert_eq!(leaf(&frames), GrowthLeaf::Linear, "{payoffs:?}");
        assert_eq!(breakpoint_from(&frames, horizon), breakpoint, "{payoffs:?}");
    }
}

/// CR 611.3a: Serra Ascendant's "As long as you have 30 or more life, this creature gets +5/+5 and
/// has flying." first answers true in the third repetition of Aetherflux Reservoir's rising gain.
#[test]
fn a_rising_gain_crossing_a_life_threshold_is_the_breakpoint() {
    use engine::analysis::repetition_delta::GrowthLeaf;
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut runner = altar_payoffs_offered(&["Genesis Chamber", "Aetherflux Reservoir"])
        .expect("the fixture holds every card");
    place(runner.state_mut(), P0, "Serra Ascendant", db);
    runner.state_mut().players[0].life = 11;
    let captured = captured_frames(&mut runner, 2);
    let frames: [GameState; 3] = captured.try_into().expect("three frames");
    assert_eq!(p0_lives(&frames), [11, 13, 16], "reach");
    assert_eq!(leaf(&frames), GrowthLeaf::Linear);
    assert_eq!(breakpoint_from(&frames, 100), Some(3));
}

/// CR 701.34a + CR 608.2d: Contagion Engine ("When this artifact enters, put a -1/-1 counter on
/// each creature target player controls.\n{4}, {T}: Proliferate twice. ...") activated beside a
/// creature with a +1/+1 counter journals each proliferate frame's push and pop around its
/// `ProliferateChoice`, and its journal replays onto the state before the activation.
#[test]
fn a_proliferate_activation_journals_its_frame_lifecycle_and_replays() {
    use engine::types::resolution::FrameKind;
    use engine::types::resolved_commands::{ResolvedFrameTransition, ResolvedRulesCommand};
    const CONTAGION_ENGINE: &str = "When this artifact enters, put a -1/-1 counter on each \
creature target player controls.\n{4}, {T}: Proliferate twice. (Choose any number of permanents \
and/or players, then give each another counter of each kind already there. Then do it again.)";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let engine_id = scenario
        .add_artifact_from_oracle(P0, "Contagion Engine", CONTAGION_ENGINE)
        .id();
    let creature = scenario.add_creature(P0, "Grown", 2, 2).id();
    scenario.with_counter(creature, CounterType::Plus1Plus1, 1);
    for _ in 0..4 {
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Green);
    }
    let mut runner = scenario.build();
    let parsed = serde_json::to_string(&runner.state().objects[&engine_id].abilities)
        .expect("abilities serialize");
    assert!(!parsed.contains("Unimplemented"), "{parsed}");
    let before = runner.state().clone();
    let ability_index = activated_index(runner.state(), engine_id);
    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: engine_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    let mut choices = 0;
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::ProliferateChoice { .. } => {
                choices += 1;
                act(
                    &mut runner,
                    GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(creature)],
                    },
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert_eq!(choices, 2, "reach: each proliferate asks its choice");
    assert_eq!(
        runner.state().objects[&creature]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&3)
    );
    let commands: Vec<ResolvedRulesCommand> = runner
        .state()
        .resolved_rules_journal
        .entries_since(before.resolved_rules_journal.entries().len())
        .iter()
        .filter_map(|entry| entry.command.clone())
        .collect();
    let frame = |command: &ResolvedRulesCommand| match command {
        ResolvedRulesCommand::FrameTransition(frame) => match &frame.transition {
            ResolvedFrameTransition::Push { frame } if frame.kind() == FrameKind::Proliferate => {
                Some(true)
            }
            ResolvedFrameTransition::PopExpected {
                kind: FrameKind::Proliferate,
            } => Some(false),
            _ => None,
        },
        _ => None,
    };
    assert_eq!(
        commands.iter().filter_map(frame).collect::<Vec<_>>(),
        [true, false, true, false]
    );
    let mut replay = before;
    for command in &commands {
        crate::support::try_apply_resolved_command(&mut replay, command)
            .unwrap_or_else(|error| panic!("{command:?} refused: {error}"));
    }
    assert_eq!(
        replay.objects[&creature]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&3)
    );
}

/// CR 119.3 + CR 733.2a: on the Genesis Chamber and Rug of Smothering altar board the j-th
/// repetition of a take casts P0's (k + j)-th spell this turn, so a take of 4 costs 4k + 10 life
/// and makes 4 Myr; the batched take carries each repetition's offered payment choices and equals
/// the performed one.
#[test]
fn a_take_over_offered_payment_choices_equals_the_performed_take() {
    let runner = altar_payoffs_offered_at(&["Genesis Chamber", "Rug of Smothering"], Some(40))
        .expect("the checked-in fixture holds every card");
    let offer = runner.state().clone();
    assert!(is_offer(&offer), "reach: the board is offered");
    assert_eq!(stated_until(&offer), Some(2));
    let k = offer.spells_cast_this_turn_by_player[&P0].len() as i32;
    let (taken, counted) = take_both_ways(&offer, 4);
    assert!(counted.applied > 0, "the take applies a repetition");
    assert_eq!(taken.players[0].life, offer.players[0].life - (4 * k + 10));
    assert_eq!(tokens(&taken, P0).len(), tokens(&offer, P0).len() + 4);
}

/// CR 733.2a: no taken offer outlives the slice carrying it, so frames whose prompts offer choices
/// do not certify; on the Rug of Smothering board the unedited frames do.
#[test]
fn frames_at_an_offering_prompt_are_not_certified() {
    use engine::analysis::repetition_delta::{probe_certification_for_tests, slice_between};
    use engine::types::resolved_commands::{ResolvedPromptTransition, ResolvedRulesCommand};
    let mut runner = altar_payoffs_offered_at(&["Genesis Chamber", "Rug of Smothering"], Some(40))
        .expect("the checked-in fixture holds every card");
    let frames = captured_frames(&mut runner, 2);
    let probe = |frames: &[GameState]| {
        probe_certification_for_tests(
            [&frames[0], &frames[1], &frames[2]],
            GameState::clone,
            P0,
            |_| {},
        )
    };
    assert!(
        probe(&frames).is_some_and(|probe| probe.condition_one && probe.certified),
        "reach: the unedited frames certify"
    );
    let offering = slice_between(&frames[0], &frames[1])
        .expect("one turn")
        .entries
        .iter()
        .find_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::PromptTransition(command)) => match &command.transition {
                ResolvedPromptTransition::Prompt {
                    resulting: prompt @ WaitingFor::PayCost { choices, .. },
                    ..
                } if !choices.is_empty() => Some(prompt.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("reach: a repetition offers payment choices");
    let mut offered = frames.clone();
    for frame in &mut offered {
        frame.waiting_for = offering.clone();
    }
    assert_eq!(probe(&offered), None);
}

/// The continuous-effect commands a repetition's journal slice records.
fn continuous_effect_commands(
    slice: &engine::analysis::repetition_delta::RepetitionSlice,
) -> Vec<engine::types::resolved_commands::ResolvedContinuousEffectEdit> {
    use engine::types::resolved_commands::ResolvedRulesCommand;
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ContinuousEffect(edit)) => Some(edit.as_ref().clone()),
            _ => None,
        })
        .collect()
}

/// CR 611.2a + CR 613.7b: each Dockside cycle installs continuous effects whose ids and end-group
/// ids the repetition draws, so a later repetition's installs are predicted with the ids that
/// repetition draws.
#[test]
fn a_dockside_repetition_predicts_its_continuous_effect_installs() {
    use engine::types::resolved_commands::ResolvedContinuousEffectEdit;
    let db = shared_card_db().expect("card db");
    let mut runner = dockside_offered(db);
    let frames = captured_frames(&mut runner, 4);
    for (predicted, performed) in predicted_and_performed(&frames) {
        let performed = continuous_effect_commands(&performed);
        assert!(
            performed
                .iter()
                .any(|edit| matches!(edit, ResolvedContinuousEffectEdit::Install(_))),
            "reach: the repetition installs an effect"
        );
        assert_eq!(continuous_effect_commands(&predicted), performed);
    }
}

/// Isochron Scepter imprinting Dramatic Reversal ("Untap all nonland permanents you control.")
/// beside two Sol Rings and Monastery Swiftspear, driven toward the Scepter's offer for up to eight
/// cycles: with `tap_rings`, both Sol Rings are tapped for mana each cycle before the Scepter is
/// activated; without, only the Scepter is activated and its cost auto-paid.
fn isochron_drive(tap_rings: bool, db: &CardDatabase) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let scepter = scenario.add_real_card(P0, "Isochron Scepter", Zone::Hand, db);
    let reversal = scenario.add_real_card(P0, "Dramatic Reversal", Zone::Hand, db);
    let rings = [
        scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db),
        scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db),
    ];
    let swiftspear = scenario.add_real_card(P0, "Monastery Swiftspear", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let score = |action: &GameAction| {
        2 * names(&[reversal])(action)
            + i32::from(matches!(
                action,
                GameAction::DecideOptionalEffect { accept: true }
            ))
    };
    cast(&mut runner, scepter, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    assert_eq!(
        runner.state().objects[&reversal].zone,
        Zone::Exile,
        "reach: the Scepter imprinted Dramatic Reversal"
    );
    for _ in 0..8 {
        if tap_rings {
            for ring in rings {
                if !runner.state().objects[&ring].tapped && !is_offer(runner.state()) {
                    let index = ability(runner.state(), ring, true);
                    activate(&mut runner, ring, index);
                    settle(&mut runner, &score);
                }
            }
        }
        if is_offer(runner.state()) {
            break;
        }
        let index = ability(runner.state(), scepter, false);
        activate(&mut runner, scepter, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    (runner, swiftspear)
}

/// CR 702.108a: each Scepter cycle casts a copy of Dramatic Reversal, so Swiftspear's prowess
/// triggers once, and the untapped Sol Rings add four mana while the Scepter costs two. Taking 5
/// from the offer gives Swiftspear five more +1/+1 and the pool ten more mana, batched, as
/// performing every repetition does; a drive that never taps the Sol Rings nets no mana and is
/// never offered.
#[test]
fn an_isochron_take_grows_swiftspear_and_the_pool_each_cycle() {
    let db = shared_card_db().expect("card db");
    let (runner, swiftspear) = isochron_drive(true, db);
    let offered = runner.state();
    assert!(is_offer(offered), "{:?}", latest_verdict(offered));
    let power = offered.objects[&swiftspear]
        .power(Reader::Outside)
        .expect("a creature");
    let toughness = offered.objects[&swiftspear]
        .toughness(Reader::Outside)
        .expect("a creature");
    let pool = offered.players[0].mana_pool.total();
    let (state, counted) = take_both_ways(offered, 5);
    assert_eq!(counted.applied, 2, "{counted:?}");
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(
        (
            state.objects[&swiftspear].power(Reader::Outside),
            state.objects[&swiftspear].toughness(Reader::Outside)
        ),
        (Some(power + 5), Some(toughness + 5))
    );
    assert_eq!(state.players[0].mana_pool.total(), pool + 10);
    let (auto, _) = isochron_drive(false, db);
    assert!(!is_offer(auto.state()));
}

/// CR 605.3b + CR 608.2d: Victory Chimes ("{T}: A player of your choice adds {C}.") asks for its
/// recipient as it resolves, inside each cycle of Isochron Scepter imprinting Dramatic Reversal
/// ("Untap all nonland permanents you control.") beside Sol Ring ("{T}: Add {C}{C}."). The recipient
/// prompt carries its paid activation as a color prompt does, so a take of four applies a stretch
/// and adds one {C} a cycle: Sol Ring's two and the Chimes' one, less the Scepter's {2}.
#[test]
fn a_recipient_choice_inside_an_isochron_cycle_is_applied() {
    let db = shared_card_db().expect("card db");
    let runner = chimes_offer(db, 2, &["Sol Ring"], &[P0], 0);
    let offered = runner.state();
    let pool = offered.players[0].mana_pool.total();
    let (state, counted) = take_both_ways(offered, 4);
    assert_eq!(state.players[0].mana_pool.total(), pool + 4);
    assert!(counted.applied > 0, "{counted:?}");
}

/// Isochron Scepter imprinting Dramatic Reversal in a game of `seats` players, beside `rocks` and
/// one Victory Chimes per seat of `recipients`, that Chimes giving its {C} to the seat, driven for
/// `cycles` cycles or to the loop's offer. P0 begins with the {2} that casts the Scepter and
/// `floating` more {C}.
fn chimes_cycles(
    db: &CardDatabase,
    seats: u8,
    rocks: &[&str],
    recipients: &[PlayerId],
    floating: usize,
    cycles: usize,
) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let scepter = scenario.add_real_card(P0, "Isochron Scepter", Zone::Hand, db);
    let reversal = scenario.add_real_card(P0, "Dramatic Reversal", Zone::Hand, db);
    let rocks: Vec<ObjectId> = (rocks.iter())
        .map(|rock| scenario.add_real_card(P0, rock, Zone::Battlefield, db))
        .collect();
    let chimes: Vec<(ObjectId, PlayerId)> = (recipients.iter())
        .map(|&seat| {
            let id = scenario.add_real_card(P0, "Victory Chimes", Zone::Battlefield, db);
            (id, seat)
        })
        .collect();
    for seat in (0..seats).map(PlayerId) {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let unit = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![unit; 2 + floating]);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let score = |action: &GameAction| {
        2 * names(&[reversal])(action)
            + i32::from(matches!(
                action,
                GameAction::DecideOptionalEffect { accept: true }
            ))
    };
    cast(&mut runner, scepter, vec![], CastPaymentMode::Auto);
    settle(&mut runner, &score);
    for _ in 0..cycles {
        for &rock in &rocks {
            let index = ability(runner.state(), rock, true);
            activate(&mut runner, rock, index);
        }
        for &(chime, seat) in &chimes {
            let selection = activatable_mana_source_selections(runner.state(), P0)
                .into_iter()
                .find(|selection| selection.source.object_id == chime)
                .expect("Victory Chimes is activated directly");
            act(&mut runner, GameAction::ActivateManaSource { selection });
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
                "reach: the Chimes asked for its recipient"
            );
            let choice = seat.0.to_string();
            act(&mut runner, GameAction::ChooseOption { choice });
        }
        let index = ability(runner.state(), scepter, false);
        activate(&mut runner, scepter, index);
        settle(&mut runner, &score);
        if is_offer(runner.state()) {
            return runner;
        }
    }
    runner
}

/// [`chimes_cycles`], asserted to reach the loop's offer.
fn chimes_offer(
    db: &CardDatabase,
    seats: u8,
    rocks: &[&str],
    recipients: &[PlayerId],
    floating: usize,
) -> GameRunner {
    let runner = chimes_cycles(db, seats, rocks, recipients, floating, 8);
    let offered = runner.state();
    assert!(is_offer(offered), "{:?}", latest_verdict(offered));
    runner
}

fn mana_totals(state: &GameState) -> Vec<usize> {
    (state.players.iter())
        .map(|player| player.mana_pool.total())
        .collect()
}

/// CR 106.4 + CR 733.2a: a take marks ∞ mana for each player whose own pool the loop raises, in the
/// color it raises, wherever Victory Chimes ("{T}: A player of your choice adds {C}.") sends its
/// mana beside Sol Ring ("{T}: Add {C}{C}."), Mind Stone ("{T}: Add {C}.") and Mox Jet ("{T}: Add
/// {B}."); as the step ends each pool empties and each mark goes with it (CR 500.5).
#[test]
fn a_take_marks_mana_for_each_player_whose_pool_it_raises() {
    let db = shared_card_db().expect("card db");
    let [black, colorless] = [ManaType::Black, ManaType::Colorless];
    for (seats, rocks, recipients, floating, mana) in [
        // P0 holds one {C} throughout, which the loop never raises.
        (2, &["Sol Ring"][..], &[P1][..], 1, &[(P1, colorless)][..]),
        (2, &["Sol Ring"], &[P0], 0, &[(P0, colorless)]),
        (3, &["Sol Ring"], &[P2], 0, &[(P2, colorless)]),
        (
            2,
            &["Sol Ring"],
            &[P0, P1],
            0,
            &[(P0, colorless), (P1, colorless)],
        ),
        (
            2,
            &["Sol Ring", "Mox Jet"],
            &[P1],
            0,
            &[(P0, black), (P1, colorless)],
        ),
        // P0's {B} stays only while the spare {C} pays, so the loop is offered once that is gone.
        (2, &["Mind Stone", "Mox Jet"], &[P1], 4, &[(P1, colorless)]),
    ] {
        let leg = format!("{rocks:?} to {recipients:?}");
        let mut runner = chimes_offer(db, seats, rocks, recipients, floating);
        let (_, offered) = offer_of(runner.state());
        assert_eq!(offered, IterationCount::Fixed(1000), "{leg}");
        let mut expected = mana_totals(runner.state());
        for (seat, _) in mana {
            expected[seat.0 as usize] += 1000;
        }
        take(&mut runner, 1000);
        let state = runner.state();
        assert_eq!(mana_totals(state), expected, "{leg}");
        let marks: BTreeSet<ResourceAxis> = (mana.iter())
            .map(|&(seat, color)| ResourceAxis::Mana(seat, color))
            .chain([ResourceAxis::Casts])
            .collect();
        let marks = BTreeMap::from([(P0, marks)]);
        assert_eq!(state.unbounded_resources, marks, "{leg}");
        assert_eq!(state.unbounded_rising, marks, "{leg}");
        let badges: BTreeSet<(PlayerId, UnboundedFamily)> = derive_views(state, Some(P1))
            .unbounded_families
            .iter()
            .map(|badge| (badge.player, badge.family))
            .collect();
        let expected: BTreeSet<(PlayerId, UnboundedFamily)> = (mana.iter())
            .map(|&(seat, _)| (seat, UnboundedFamily::Mana))
            .chain([(P0, UnboundedFamily::Casts)])
            .collect();
        assert_eq!(badges, expected, "{leg}");
        pass_to_step_end(&mut runner);
        let state = runner.state();
        assert_eq!(mana_totals(state), vec![0; seats.into()], "{leg}");
        assert!(state.unbounded_resources.is_empty(), "{leg}");
        assert!(state.unbounded_rising.is_empty(), "{leg}");
    }
}

/// CR 118.3 + CR 733.2a: Mind Stone's {C} pays half of Isochron Scepter's {2}, so each {C} in P0's
/// pool pays for one more cycle, and the {C} each of two Victory Chimes gives P1 pays for none.
#[test]
fn a_loop_is_offered_for_no_more_cycles_than_its_controllers_pool_pays() {
    let db = shared_card_db().expect("card db");
    let runner = chimes_cycles(db, 2, &["Mind Stone"], &[P1, P1], 10, 6);
    let state = runner.state();
    let [own, given] = mana_totals(state)[..] else {
        panic!("two pools");
    };
    assert!((1..10).contains(&own), "reach: {own} {{C}} left of ten");
    assert_eq!(given, 2 * (10 - own), "reach: P1's pool grew each cycle");
    if is_offer(state) {
        let offered = fixed(&offer_of(state).1);
        assert!(offered as usize <= own, "{offered} offered, {own} payable");
    }
}

/// CR 601.2h: Isochron Scepter's ("{2}, {T}: You may copy the exiled card. …") first cycle pays
/// its {2} from both Sol Rings' ("{T}: Add {C}{C}.") floating mana and the next from one, so the
/// activation's payment record names the other Sol Ring only while the two read alike.
/// The rename is synthetic. The nearest printed card is Mirage Mirror ("{2}: This artifact becomes a copy of target artifact, creature, enchantment, or land until end of turn."): a Mirror holding Sol Ring's copy that becomes a copy of Mox Diamond reads unlike the Sol Ring it paid as.
#[test]
fn a_payment_source_that_reads_unlike_its_successor_refuses() {
    use engine::analysis::repetition_delta::probe_certification_for_tests;
    let db = shared_card_db().expect("card db");
    let (mut runner, _) = isochron_drive(true, db);
    let frames = captured_frames(&mut runner, 2);
    let window = |s1: &GameState| {
        probe_certification_for_tests([&frames[0], s1, &frames[2]], GameState::clone, P0, |_| {})
    };
    assert!(
        window(&frames[1]).is_some_and(|probe| probe.condition_one),
        "reach: the window's first cycle advanced is its second"
    );
    let mut unlike = frames[1].clone();
    let ring = battlefield_id(&unlike, "Sol Ring");
    unlike.objects.get_mut(&ring).expect("a Sol Ring").name = "Mox Diamond".to_string();
    assert!(window(&unlike).is_none());
}

/// The objects `slice` moves from `from` to `to`, in record order.
fn moved_between(
    slice: &engine::analysis::repetition_delta::RepetitionSlice,
    from: Zone,
    to: Zone,
) -> Vec<ObjectId> {
    use engine::types::resolved_commands::ResolvedRulesCommand;
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ZoneChange(command))
                if command.from == from && command.to == to =>
            {
                Some(command.object.object_id)
            }
            _ => None,
        })
        .collect()
}

/// Whether the delta measured over `window`'s three starts predicts the repetition from `start`.
fn predicts(window: &[GameState], start: &GameState) -> bool {
    engine::analysis::repetition_delta::predicted_slices_for_tests(
        [&window[0], &window[1], &window[2]],
        GameState::clone,
        P0,
        &[start],
    )
    .is_some()
}

/// The untapped Treasures on `state`'s battlefield.
fn untapped_treasures(state: &GameState) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].name == "Treasure" && !state.objects[id].tapped)
        .collect()
}

/// CR 601.2h + CR 733.2a: each later Dockside repetition sacrifices the Treasures at the
/// positions of the payer's order the measured one did, so every predicted slice is the performed
/// one.
#[test]
fn a_dockside_repetition_predicts_its_payment() {
    use engine::analysis::repetition_delta::condition_one_equal_for_tests;
    let db = shared_card_db().expect("card db");
    let mut runner = dockside_offered(db);
    let frames = captured_frames(&mut runner, 6);
    let rows = predicted_and_performed(&frames[1..]);
    assert_eq!(rows.len(), 3);
    for (predicted, performed) in rows {
        assert_eq!(
            moved_between(&performed, Zone::Battlefield, Zone::Graveyard).len(),
            4,
            "reach: the repetition sacrifices four Treasures"
        );
        assert!(condition_one_equal_for_tests(&predicted, &performed));
    }
}

/// CR 106.4 + CR 118.3a: each later Isochron repetition pays the Scepter's {2} from the floating
/// units at the ranks the measured one spent, so every predicted slice is the performed one; the
/// Sol Rings it taps are named by identity.
#[test]
fn an_isochron_repetition_predicts_its_pool_spend() {
    use engine::analysis::repetition_delta::condition_one_equal_for_tests;
    use engine::types::resolved_commands::{ResolvedRulesCommand, RulesExecutionNodeKind};
    let db = shared_card_db().expect("card db");
    let (mut runner, _) = isochron_drive(true, db);
    assert!(is_offer(runner.state()), "reach: the Scepter is offered");
    let frames = captured_frames(&mut runner, 5);
    let rings: BTreeSet<ObjectId> = frames[0]
        .battlefield
        .iter()
        .copied()
        .filter(|id| frames[0].objects[id].name == "Sol Ring")
        .collect();
    assert_eq!(rings.len(), 2);
    for (predicted, performed) in predicted_and_performed(&frames) {
        let commands = || {
            performed
                .entries
                .iter()
                .filter_map(|entry| entry.command.as_ref())
        };
        let inserted: BTreeSet<_> = commands()
            .filter_map(|command| match command {
                ResolvedRulesCommand::ManaInsert(insert) => Some(insert.unit.pip_id),
                _ => None,
            })
            .collect();
        assert!(
            commands().any(
                |command| matches!(command, ResolvedRulesCommand::ManaSpend(spend)
                if spend.units.iter().any(|spent| !inserted.contains(&spent.unit.pip_id)))
            ),
            "reach: a spend takes a unit the repetition did not add"
        );
        let sources: BTreeSet<ObjectId> = performed
            .nodes
            .iter()
            .filter_map(|node| match &node.kind {
                RulesExecutionNodeKind::ActivatedMana { source } => Some(source.object_id),
                _ => None,
            })
            .collect();
        assert_eq!(sources, rings);
        assert!(condition_one_equal_for_tests(&predicted, &performed));
    }
}

/// CR 601.2h: a start whose payer's order lacks a position the measured payment took from
/// refuses the prediction.
#[test]
fn a_payment_position_the_frame_lacks_refuses() {
    let db = shared_card_db().expect("card db");
    let mut runner = dockside_offered(db);
    let frames = captured_frames(&mut runner, 5);
    let window = &frames[1..4];
    assert!(predicts(window, &window[2]), "reach: the start predicts");
    let mut start = window[2].clone();
    for id in untapped_treasures(&start).into_iter().skip(3) {
        start.objects.get_mut(&id).expect("a Treasure").tapped = true;
    }
    assert_eq!(untapped_treasures(&start).len(), 3);
    assert!(!predicts(window, &start));
}

/// CR 601.2h: Lotus Petal ("{T}, Sacrifice this artifact: Add one mana of any color."), tapped
/// through the drive and untapped at a start, holds the order position a Treasure held with the
/// same rows; it is another card, so the prediction refuses.
#[test]
fn a_payment_source_with_another_card_refuses() {
    let db = shared_card_db().expect("card db");
    let (mut runner, extra) = dockside_offered_with(&[("Lotus Petal", true)], db);
    assert!(
        is_offer(runner.state()),
        "{:?}",
        latest_verdict(runner.state())
    );
    let frames = captured_frames(&mut runner, 5);
    let window = &frames[1..4];
    assert!(predicts(window, &window[2]), "reach: the start predicts");
    let mut start = window[2].clone();
    start
        .objects
        .get_mut(&extra[0])
        .expect("Lotus Petal")
        .tapped = false;
    assert!(!predicts(window, &start));
}

/// CR 106.6 + CR 601.2h: Mishra's Workshop ("{T}: Add {C}{C}{C}. Spend this mana only to cast
/// artifact spells.") stays untapped before the Treasures in the payer's order, a position no
/// payment takes from; a start holding an untapped Mountain ("({T}: Add {R}.)") there instead
/// would be paid differently, so the prediction refuses.
#[test]
fn a_payment_source_before_the_positions_differs_refuses() {
    let db = shared_card_db().expect("card db");
    let (mut runner, extra) = dockside_offered_with(&[("Mishra's Workshop", false)], db);
    assert!(
        is_offer(runner.state()),
        "{:?}",
        latest_verdict(runner.state())
    );
    let frames = captured_frames(&mut runner, 5);
    let window = &frames[1..4];
    assert!(
        window.iter().all(|frame| !frame.objects[&extra[0]].tapped),
        "reach: no payment taps the Workshop"
    );
    assert!(predicts(window, &window[2]), "reach: the start predicts");
    let mut start = window[2].clone();
    let mountain = battlefield_id(&start, "Mountain");
    start.objects.get_mut(&extra[0]).expect("Workshop").tapped = true;
    start.objects.get_mut(&mountain).expect("Mountain").tapped = false;
    assert!(!predicts(window, &start));
}

/// CR 601.2i + CR 707.12: a cast copy is created in exile and moves to the stack through recorded
/// commands, so each performed Isochron repetition's slice re-applies onto its own start.
#[test]
fn an_isochron_copy_cast_slice_reapplies() {
    use engine::analysis::repetition_delta::{repetition_state_diff, slice_between};
    use engine::types::resolved_commands::ResolvedRulesCommand;
    let db = shared_card_db().expect("card db");
    let (runner, _) = isochron_drive(true, db);
    assert!(is_offer(runner.state()), "reach: the Scepter is offered");
    let mut state = runner.state().clone();
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        take_recorded(&mut state, 3);
    }
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(captures.len(), 3);
    for capture in &captures {
        let slice = slice_between(&capture.start, &capture.end).expect("one turn");
        let mut applied = capture.start.clone();
        assert_eq!(
            engine::game::period_batch::apply_slice(&mut applied, &slice),
            Ok(())
        );
        assert!(
            slice.entries.iter().any(|entry| matches!(&entry.command,
                Some(ResolvedRulesCommand::CopyCreation(copy)) if copy.body.zone == Zone::Exile)),
            "reach: the copy is created in exile"
        );
        let differing: BTreeSet<String> = repetition_state_diff(&applied, &capture.end)
            .iter()
            .map(ToString::to_string)
            .collect();
        // Allocator marks are set by the caller that measured their strides.
        assert_eq!(
            differing,
            BTreeSet::from([
                "next_logical_zone_change_group_id".to_string(),
                "next_object_id".to_string()
            ])
        );
    }
}

/// CR 704.3 + CR 704.5d: the Treasures a Dockside repetition sacrifices cease in one sweep each,
/// in the order they reached the graveyard.
#[test]
fn a_token_sweep_ceases_in_zone_order() {
    use engine::analysis::repetition_delta::slice_between;
    use engine::types::resolved_commands::ResolvedRulesCommand;
    let db = shared_card_db().expect("card db");
    let mut runner = dockside_offered(db);
    let frames = captured_frames(&mut runner, 1);
    let slice = slice_between(&frames[0], &frames[1]).expect("one turn");
    let ceased: Vec<ObjectId> = slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ObjectCease(command)) => Some(command.object.object_id),
            _ => None,
        })
        .collect();
    assert_eq!(ceased.len(), 4, "reach: four Treasures cease");
    assert_eq!(
        ceased,
        moved_between(&slice, Zone::Battlefield, Zone::Graveyard)
    );
}

/// CR 601.2h + CR 733.2a: the Basalt Monolith + Power Artifact take pays each untap's {1} from a
/// pool of colorless units at the rank the measured repetition spent, so it batches and reaches
/// what performing every repetition reaches.
#[test]
fn a_basalt_take_matches_performing_every_repetition() {
    let db = shared_card_db().expect("card db");
    let (mut runner, basalt, mana, untap) = basalt_board(db);
    'offer: for _ in 0..4 {
        for index in [mana, untap] {
            activate(&mut runner, basalt, index);
            settle(&mut runner, &|_| 0);
            if is_offer(runner.state()) {
                break 'offer;
            }
        }
    }
    assert!(is_offer(runner.state()), "reach: the period is offered");
    for n in [5, 12] {
        let (_, counted) = take_both_ways(runner.state(), n);
        assert!(counted.applied > 0, "take of {n}: {counted:?}");
    }
}

/// Verbatim Oracle text (Vengeance Mission).
const VENGEANCE_MISSION: &str = "Whenever a creature dies, put a quest counter on this enchantment. Target opponent loses 1 life. That player loses 2 life instead if there are seven or more quest counters on this enchantment.";

fn quest_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Generic("quest".into()))
        .copied()
        .unwrap_or(0)
}

/// CR 608.2c + CR 614.15: Vengeance Mission's override replaces the life loss it restates, and
/// the quest counter is put first: from five counters a death costs the targeted opponent 1
/// (six counters), the next 2 (the seventh counter lands before the read); the other opponent
/// and the Mission's controller lose nothing.
#[test]
fn a_vengeance_mission_death_costs_the_targeted_opponent_two_from_its_seventh_counter() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let mission = scenario
        .add_enchantment_from_oracle(P0, "Vengeance Mission", VENGEANCE_MISSION)
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&mission)
        .expect("the Mission")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Generic("quest".into()), 5);
    let aims_p1 = |action: &GameAction| {
        i32::from(matches!(
            action,
            GameAction::ChooseTarget { target: Some(TargetRef::Player(seat)) } if *seat == P1
        ))
    };
    let mut seen = Vec::new();
    for _ in 0..2 {
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &aims_p1);
        seen.push((
            quest_counters(runner.state(), mission),
            lives(runner.state()),
        ));
    }
    assert_eq!(seen, vec![(6, vec![20, 19, 20]), (7, vec![20, 17, 20])]);
    assert_eq!(runner.life(p2), 20);
}

/// Verbatim Oracle text (From Father to Son).
const FROM_FATHER_TO_SON: &str = "Search your library for a Vehicle card, reveal it, and put it into your hand. If this spell was cast from a graveyard, put that card onto the battlefield instead. Then shuffle.\nFlashback {4}{W}{W}{W} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn moves_of(events: &[GameEvent], id: ObjectId) -> Vec<(Option<Zone>, Zone)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                ..
            } if *object_id == id => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

fn shuffles(events: &[GameEvent], seat: PlayerId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: engine::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                } if *player_id == seat
            )
        })
        .count()
}

/// Resolves From Father to Son cast from `zone` (the hand, or the graveyard by flashback,
/// CR 702.34a) with one Vehicle in P0's library; the Vehicle's moves and P0's shuffles.
fn from_father_to_son(zone: Zone) -> (GameState, Vec<(Option<Zone>, Zone)>, usize) {
    use engine::types::mana::{ManaCost, ManaCostShard};
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vehicle = scenario
        .add_creature_to_library_top(P0, "Test Vehicle", 3, 3)
        .as_artifact()
        .with_subtypes(vec!["Vehicle"])
        .id();
    scenario.add_card_to_library_top(P0, "Filler");
    let cost = ManaCost::Cost {
        generic: 3,
        shards: vec![ManaCostShard::White],
    };
    let spell = match zone {
        Zone::Hand => scenario
            .add_spell_to_hand_from_oracle(P0, "From Father to Son", false, FROM_FATHER_TO_SON)
            .with_mana_cost(ManaCost::zero())
            .id(),
        _ => {
            let id = scenario
                .add_spell_to_graveyard(P0, "From Father to Son", false)
                .with_mana_cost(cost)
                .from_oracle_text(FROM_FATHER_TO_SON)
                .id();
            let units = "WWWCCCC"
                .chars()
                .map(|c| {
                    let color = if c == 'W' {
                        ManaType::White
                    } else {
                        ManaType::Colorless
                    };
                    ManaUnit::new(color, ObjectId(9_999), false, vec![])
                })
                .collect();
            scenario.with_mana_pool(P0, units);
            id
        }
    };
    let mut runner = scenario.build();
    let mut events = runner.cast(spell).resolve().events().to_vec();
    let WaitingFor::SearchChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(cards.contains(&vehicle), "the search offers the Vehicle");
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![vehicle],
            })
            .expect("the search resumes the spell")
            .events,
    );
    let state = runner.state().clone();
    (
        state.clone(),
        moves_of(&events, vehicle),
        shuffles(&events, P0),
    )
}

/// CR 701.23a + CR 608.2c + CR 614.15: From Father to Son puts the found Vehicle into its
/// caster's hand; cast from a graveyard, the override puts it onto the battlefield instead of
/// that hand move.
#[test]
fn from_father_to_son_puts_the_vehicle_where_its_cast_route_says() {
    let (state, moves, shuffled) = from_father_to_son(Zone::Hand);
    assert_eq!(moves, vec![(Some(Zone::Library), Zone::Hand)]);
    assert_eq!(shuffled, 1);
    assert!(state.players[0]
        .hand
        .iter()
        .any(|id| state.objects[id].name == "Test Vehicle"));

    let (state, moves, shuffled) = from_father_to_son(Zone::Graveyard);
    assert_eq!(moves, vec![(Some(Zone::Library), Zone::Battlefield)]);
    assert_eq!(shuffled, 1);
    assert!(state
        .battlefield
        .iter()
        .any(|id| state.objects[id].name == "Test Vehicle"));
}

/// Verbatim Oracle text (The Five Doctors).
const THE_FIVE_DOCTORS: &str = "Kicker {5} (You may pay an additional {5} as you cast this spell.)\nSearch your library and/or graveyard for up to five Doctor cards, reveal them, and put them into your hand. If you search your library this way, shuffle. If this spell was kicked, put those cards onto the battlefield instead of putting them into your hand.";

/// CR 701.23a: unkicked, The Five Doctors puts the Doctors it finds into its caster's hand
/// without moving them through the battlefield.
#[test]
fn the_five_doctors_unkicked_puts_the_doctors_into_the_hand() {
    use engine::types::mana::ManaCost;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let doctors: Vec<ObjectId> = (1..=3)
        .map(|n| {
            scenario
                .add_creature_to_library_top(P0, &format!("Doctor {n}"), 2, 2)
                .with_subtypes(vec!["Time Lord", "Doctor"])
                .id()
        })
        .collect();
    scenario.add_card_to_library_top(P0, "Filler");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "The Five Doctors", false, THE_FIVE_DOCTORS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let mut events = runner.cast(spell).resolve().events().to_vec();
    // CR 608.2d: branch 0 searches every listed zone.
    events.extend(
        runner
            .act(GameAction::ChooseBranch { index: 0 })
            .expect("the zone choice is answered")
            .events,
    );
    let WaitingFor::SearchChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected SearchChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        doctors.iter().all(|id| cards.contains(id)),
        "the search offers the Doctors"
    );
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: doctors.clone(),
            })
            .expect("the search resumes the spell")
            .events,
    );
    for id in &doctors {
        assert_eq!(runner.state().objects[id].zone, Zone::Hand, "{id:?}");
        assert!(
            moves_of(&events, *id)
                .iter()
                .all(|(_, to)| *to != Zone::Battlefield),
            "{id:?}: {:?}",
            moves_of(&events, *id)
        );
    }
    assert_eq!(shuffles(&events, P0), 1);
}

/// Board B: Phyrexian Altar, Walking Corpse and a Swamp on P0's battlefield and Gravecrawler in
/// P0's graveyard; `p0` beside them, `p0_oracle` built from verbatim Oracle text, `p1` on P1's
/// side, `libraries[seat]` Swamps in each library (20 when unnamed). A repetition casts
/// Gravecrawler from the graveyard ("You may cast this card from your graveyard as long as you
/// control a Zombie.") and sacrifices it to the Altar ("Sacrifice a creature: Add one mana of any
/// color.").
struct AltarLoop {
    runner: GameRunner,
    altar: ObjectId,
    gravecrawler: ObjectId,
    built: Vec<ObjectId>,
    aim: Option<PlayerId>,
    /// Whether the last half was the cast.
    casts: bool,
}

impl AltarLoop {
    fn new(
        db: &CardDatabase,
        p0: &[&str],
        p0_oracle: &[(&str, &str)],
        p1: &[&str],
        lives: &[i32],
        libraries: &[usize],
        aim: Option<PlayerId>,
    ) -> Self {
        let mut scenario = GameScenario::new_n_player(lives.len() as u8, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for (seat, life) in lives.iter().enumerate() {
            scenario.with_life(PlayerId(seat as u8), *life);
        }
        let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
        let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
        for name in p0 {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let built = p0_oracle
            .iter()
            .map(|(name, text)| scenario.add_enchantment_from_oracle(P0, name, text).id())
            .collect();
        for name in p1 {
            scenario.add_real_card(P1, name, Zone::Battlefield, db);
        }
        for seat in 0..lives.len() {
            for _ in 0..libraries.get(seat).copied().unwrap_or(20) {
                scenario.add_real_card(PlayerId(seat as u8), "Swamp", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        Self {
            runner,
            altar,
            gravecrawler,
            built,
            aim,
            casts: false,
        }
    }

    fn with_quest_counters(mut self, count: u32) -> Self {
        let mission = self.built[0];
        self.runner
            .state_mut()
            .objects
            .get_mut(&mission)
            .expect("the Mission")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("quest".into()), count);
        self
    }

    fn score(&self) -> impl Fn(&GameAction) -> i32 {
        let (gravecrawler, aim) = (self.gravecrawler, self.aim);
        move |action: &GameAction| {
            2 * names(&[gravecrawler])(action)
                + chooses_color(ManaType::Black)(action)
                + i32::from(matches!(
                    (action, aim),
                    (GameAction::ChooseTarget { target: Some(TargetRef::Player(seat)) }, Some(aim))
                        if *seat == aim
                ))
        }
    }

    fn settle(&mut self) {
        let score = self.score();
        settle(&mut self.runner, &score);
    }

    fn decline(&mut self) {
        act(&mut self.runner, GameAction::DeclineShortcut);
        self.settle();
    }

    /// Recasts Gravecrawler and sacrifices it, a half at a time, until an offer stands at a
    /// frame whose lives are `at` (any frame when `None`), declining every other offer; the
    /// offered count. `None` when the drive ends first.
    fn offer_at(&mut self, at: Option<&[i32]>) -> Option<u32> {
        for _ in 0..40 {
            self.casts = !self.casts;
            let step = if self.casts {
                let card_id = self.runner.state().objects[&self.gravecrawler].card_id;
                self.runner.act(GameAction::CastSpell {
                    object_id: self.gravecrawler,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                })
            } else {
                let ability_index = ability(self.runner.state(), self.altar, true);
                self.runner.act(GameAction::ActivateAbility {
                    source_id: self.altar,
                    ability_index,
                    payment_mode: CastPaymentMode::Auto,
                })
            };
            if step.is_err() {
                return None;
            }
            self.settle();
            while let WaitingFor::LoopShortcut { schema, .. } = &self.runner.state().waiting_for {
                let IterationCount::Fixed(count) = schema.iteration_count else {
                    panic!("an unbounded count: {:?}", schema.iteration_count);
                };
                if at.is_none_or(|at| lives(self.runner.state()) == at) {
                    return Some(count);
                }
                self.decline();
            }
            if self.runner.state().game_end.is_some() {
                return None;
            }
        }
        None
    }

    /// The offers standing at the next `n` offer frames, each with the lives at it; each is
    /// declined.
    fn offers(&mut self, n: usize) -> Vec<(u32, Vec<i32>)> {
        let mut seen = Vec::new();
        while seen.len() < n {
            let Some(count) = self.offer_at(None) else {
                break;
            };
            seen.push((count, lives(self.runner.state())));
            self.decline();
        }
        seen
    }

    fn state(&self) -> &GameState {
        self.runner.state()
    }
}

fn winner(state: &GameState) -> Option<PlayerId> {
    state.game_end.as_ref().and_then(|end| end.winner)
}

/// Verbatim Oracle text (Spellshock).
const SPELLSHOCK: &str =
    "Whenever a player casts a spell, this enchantment deals 2 damage to that player.";
/// Verbatim Oracle text (Support Mission).
const SUPPORT_MISSION: &str = "Whenever a creature you control enters, put a quest counter on this enchantment. Put a +1/+1 counter on that creature. If this enchantment has five or more quest counters on it, instead put two +1/+1 counters on that creature.";

/// CR 614.1a + CR 614.15 + CR 733.2a: Phial of Galadriel ("If you would gain life while you
/// have 5 or less life, you gain twice that much life instead.") beside Zulaport Cutthroat
/// ("Whenever this creature or another creature you control dies, each opponent loses 1 life and
/// you gain 1 life.") on board B: each repetition P1 loses 1 and P0 gains 2 while at 5 or less,
/// else 1. At the frame where P0 is at 5 and P1 at 18, the replayed pair straddles the doubling;
/// the count is P1's life (CR 704.5a), and the take leaves P0 at 5 + 2 + 17 = 24.
#[test]
fn a_life_gain_doubling_crossing_inside_the_pair_is_offered_and_taken() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat", "Phial of Galadriel"],
        &[],
        &[],
        &[1, 20],
        &[],
        None,
    );
    assert_eq!(
        board.offer_at(Some(&[3, 19])),
        Some(19),
        "reach: the frame before the straddle"
    );
    board.decline();
    assert_eq!(board.offer_at(Some(&[5, 18])), Some(18));
    let after = taken(board.state(), 18);
    assert_eq!(lives(&after), vec![24, 0]);
    assert_eq!(winner(&after), Some(P0));
}

/// CR 614.1a + CR 119.3: the same board with Spellshock ("Whenever a player casts a spell, this
/// enchantment deals 2 damage to that player.") from P0 at 10: each cast costs P0 2 before the
/// sacrifice's gain, so P0 falls 1 a repetition to 7, then holds there (7 − 2 = 5, the gain
/// doubled to 2). Each offer counts P1's life, and the take leaves P0 at 7.
#[test]
fn a_life_gain_doubling_that_turns_on_is_offered_at_each_frame() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat", "Phial of Galadriel"],
        &[("Spellshock", SPELLSHOCK)],
        &[],
        &[10, 20],
        &[],
        None,
    );
    let offers = board.offers(4);
    assert_eq!(
        offers,
        vec![
            (19, vec![9, 19]),
            (18, vec![8, 18]),
            (17, vec![7, 17]),
            (16, vec![7, 16])
        ]
    );
    let count = board.offer_at(None).expect("the next offer");
    assert_eq!(count, 15);
    let after = taken(board.state(), count);
    assert_eq!(lives(&after), vec![7, 0]);
    assert_eq!(winner(&after), Some(P0));
}

/// CR 733.2a: from P0 at 20 Phial's doubling never applies; each offer counts P1's life and the
/// take gains P0 1 a repetition.
#[test]
fn a_life_gain_doubling_that_never_applies_keeps_its_offer() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat", "Phial of Galadriel"],
        &[],
        &[],
        &[20, 20],
        &[],
        None,
    );
    assert_eq!(board.offer_at(None), Some(19));
    assert_eq!(lives(board.state()), vec![21, 19]);
    let after = taken(board.state(), 19);
    assert_eq!(lives(&after), vec![40, 0]);
    assert_eq!(winner(&after), Some(P0));
}

/// CR 119.3 + CR 704.5a: Spellshock without Phial, P0 at L when offered: the k-th repetition's
/// cast leaves P0 at L − (k − 1) − 2, so the count is L − 2 and the take leaves P0 at 2.
#[test]
fn a_spellshock_period_without_a_crossing_keeps_its_count() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat"],
        &[("Spellshock", SPELLSHOCK)],
        &[],
        &[10, 20],
        &[],
        None,
    );
    let offers = board.offers(2);
    assert_eq!(offers, vec![(7, vec![9, 19]), (6, vec![8, 18])]);
    let count = board.offer_at(None).expect("the next offer");
    assert_eq!((count, lives(board.state())), (5, vec![7, 17]));
    let after = taken(board.state(), count);
    assert_eq!(lives(&after), vec![2, 12]);
    assert_eq!(winner(&after), None);
}

/// CR 614.1a + CR 614.11 + CR 104.2b: Laboratory Maniac ("If you would draw a card while your
/// library has no cards in it, you win the game instead.") beside Moldervine Reclamation
/// ("Whenever a creature you control dies, you gain 1 life and draw a card.") and Altar of the
/// Brood on board B: one draw a repetition, so from three cards the fourth repetition's draw is
/// replaced by the win. Offered 4, and the take ends the game with P0 the winner.
#[test]
fn a_draw_replaced_by_a_win_is_counted_to_the_win() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &[
            "Moldervine Reclamation",
            "Laboratory Maniac",
            "Altar of the Brood",
        ],
        &[],
        &[],
        &[20, 20],
        &[4, 20],
        None,
    );
    assert_eq!(board.offer_at(None), Some(4));
    assert_eq!(board.state().players[0].library.len(), 3);
    assert_eq!(stated_until(board.state()), Some(2));
    let after = taken(board.state(), 4);
    assert_eq!(winner(&after), Some(P0));
}

/// CR 704.5a: the same board with Zulaport Cutthroat and P1 below P0's library: the count is
/// P1's life, and the take draws one card a repetition but the last, whose Zulaport loss ends the
/// game before Moldervine's draw resolves.
#[test]
fn a_draw_replacement_the_period_never_reaches_keeps_its_count() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &[
            "Moldervine Reclamation",
            "Laboratory Maniac",
            "Altar of the Brood",
            "Zulaport Cutthroat",
        ],
        &[],
        &[],
        &[20, 8],
        &[30, 20],
        None,
    );
    assert_eq!(board.offer_at(None), Some(7));
    assert_eq!(lives(board.state()), vec![22, 7]);
    let library = board.state().players[0].library.len();
    let after = taken(board.state(), 7);
    assert_eq!(winner(&after), Some(P0));
    assert_eq!(after.players[0].library.len(), library - 6);
}

/// CR 614.1a + CR 704.5b: Moldervine Reclamation beside Phial ("If you would draw a card while
/// you have no cards in hand, draw two cards instead.") from an empty hand: the first draw is
/// doubled and the hand never empties again, so each repetition draws one card and the count is
/// the cards left in P0's library.
#[test]
fn a_draw_doubling_crossed_before_the_offer_counts_the_library() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Moldervine Reclamation", "Phial of Galadriel"],
        &[],
        &[],
        &[20, 20],
        &[8, 20],
        None,
    );
    assert_eq!(board.offer_at(None), Some(6));
    assert_eq!(board.state().players[0].library.len(), 6);
    let after = taken(board.state(), 6);
    assert!(after.players[0].library.is_empty());
    assert_eq!(winner(&after), None);
    assert!(eliminated(&after).is_empty());
}

/// CR 608.2c + CR 614.15 + CR 733.2a: Vengeance Mission on board B with Zulaport, aimed at P1:
/// each repetition P1 loses 1 to Zulaport and 1 to the Mission, 2 once the Mission's own counter
/// makes seven. From five counters and P1 at 12: 12 → 10 → 7 → 4 → 1 → out, five repetitions.
/// The record resolves the Mission before Zulaport, so the fifth repetition ends the game before
/// its gain: P0 gains 4 and loses none.
#[test]
fn a_vengeance_mission_crossing_its_seventh_counter_is_counted_on_two_seats() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat"],
        &[("Vengeance Mission", VENGEANCE_MISSION)],
        &[],
        &[20, 14],
        &[],
        Some(P1),
    )
    .with_quest_counters(4);
    assert_eq!(board.offer_at(Some(&[21, 12])), Some(5));
    let mission = board.built[0];
    assert_eq!(quest_counters(board.state(), mission), 5);
    let after = taken(board.state(), 5);
    assert_eq!(winner(&after), Some(P0));
    assert_eq!(after.players[0].life, 25);
    assert_eq!(quest_counters(&after, mission), 10);
}

/// CR 608.2c + CR 603.3d + CR 601.2c: the three-seat Vengeance board aimed at P1 from five
/// counters with P1 at 10 and P2 at 11: the sixth counter costs P1 2 (8); from the seventh P1
/// loses 3 a repetition and P2 1 while P1 remains (5, 2, out at the fourth; P2 7), then P2 alone
/// loses 3 (4, 1, out at the seventh). Offered 7, and the take wins.
#[test]
fn a_vengeance_mission_crossing_on_three_seats_re_aims_at_the_seat_left() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat"],
        &[("Vengeance Mission", VENGEANCE_MISSION)],
        &[],
        &[20, 12, 12],
        &[],
        Some(P1),
    )
    .with_quest_counters(4);
    assert_eq!(board.offer_at(Some(&[21, 10, 11])), Some(7));
    let after = taken(board.state(), 7);
    assert_eq!(winner(&after), Some(P0));
    assert_eq!(eliminated(&after), vec![P1, PlayerId(2)]);
}

/// CR 800.4a + CR 603.3d: the same board at seven counters with P1 at 5 and P2 at 9, whose
/// second replayed repetition removes P1 (5 → 2 → out); P2 then 8, 7 and 3 a repetition: 4, 1,
/// out at the fifth. Offered 5, and the take wins.
#[test]
fn a_vengeance_mission_period_a_seat_leaves_in_is_read_on_its_first_repetition() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat"],
        &[("Vengeance Mission", VENGEANCE_MISSION)],
        &[],
        &[20, 12, 12],
        &[],
        Some(P1),
    )
    .with_quest_counters(4);
    assert_eq!(board.offer_at(Some(&[23, 5, 9])), Some(5));
    let after = taken(board.state(), 5);
    assert_eq!(winner(&after), Some(P0));
    assert_eq!(eliminated(&after), vec![P1, PlayerId(2)]);
}

/// CR 614.1a + CR 614.15 + CR 400.7: Support Mission on board B with Zulaport: Gravecrawler's
/// entry puts a quest counter on the Mission and one +1/+1 counter on Gravecrawler, two from
/// five quest counters; Gravecrawler then dies a new object. Each offer counts P1's life, and
/// the take adds a quest counter a repetition and none of its +1/+1 counters to the Mission.
#[test]
fn a_support_mission_crossing_its_fifth_counter_passes_the_cover() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat"],
        &[("Support Mission", SUPPORT_MISSION)],
        &[],
        &[20, 20],
        &[],
        None,
    )
    .with_quest_counters(2);
    let offers = board.offers(4);
    assert_eq!(
        offers,
        vec![
            (19, vec![21, 19]),
            (18, vec![22, 18]),
            (17, vec![23, 17]),
            (16, vec![24, 16])
        ]
    );
    let count = board.offer_at(None).expect("the next offer");
    let mission = board.built[0];
    let quest = quest_counters(board.state(), mission);
    let after = taken(board.state(), count);
    assert_eq!(lives(&after)[1], 0);
    assert_eq!(winner(&after), Some(P0));
    assert_eq!(quest_counters(&after, mission), quest + count);
    assert!(!after.objects[&mission]
        .counters(Reader::Outside)
        .contains_key(&CounterType::Plus1Plus1));
}

/// CR 614.1a + CR 733.2a: the Support Mission board's first offer, at three quest counters, is
/// one whose replayed repetitions cross the fifth counter; the take costs P1 its 19 life to
/// Zulaport and adds a quest counter a repetition. The third offer, past the crossing, is 17.
#[test]
fn a_support_mission_offer_the_crossing_re_signs_is_performed() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat"],
        &[("Support Mission", SUPPORT_MISSION)],
        &[],
        &[20, 20],
        &[],
        None,
    )
    .with_quest_counters(2);
    assert_eq!(board.offer_at(None), Some(19));
    let mission = board.built[0];
    assert_eq!(quest_counters(board.state(), mission), 3);
    let after = taken(board.state(), 19);
    assert_eq!(lives(&after)[1], 0);
    assert_eq!(winner(&after), Some(P0));
    assert_eq!(quest_counters(&after, mission), 3 + 19);
    assert!(!after.objects[&mission]
        .counters(Reader::Outside)
        .contains_key(&CounterType::Plus1Plus1));
    board.decline();
    board.offers(1);
    assert_eq!(board.offer_at(None), Some(17));
}

/// CR 608.2c + CR 614.15: the card-data Support Mission reads the quest counter its trigger just
/// put: from three counters a Walking Corpse enters with one +1/+1 counter, from four with two,
/// and the Mission gets no +1/+1 counter.
#[test]
fn a_support_mission_from_card_data_puts_two_counters_from_its_fifth_quest_counter() {
    let Some(db) = shared_card_db() else { return };
    for (quest, plus) in [(3, 1), (4, 2)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mission = scenario.add_real_card(P0, "Support Mission", Zone::Battlefield, db);
        let corpse = scenario.add_real_card(P0, "Walking Corpse", Zone::Hand, db);
        for _ in 0..2 {
            scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&mission)
            .expect("the Mission")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("quest".into()), quest);
        cast(&mut runner, corpse, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &|_| 0);
        let state = runner.state();
        assert_eq!(state.objects[&corpse].zone, Zone::Battlefield);
        assert_eq!(quest_counters(state, mission), quest + 1);
        assert_eq!(
            state.objects[&corpse]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(plus),
            "from {quest} quest counters"
        );
        assert!(!state.objects[&mission]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Plus1Plus1));
    }
}

/// CR 608.2c: Vengeance Mission below seven counters costs P1 2 a repetition with Zulaport; from
/// P1 at 10 the count is 5, and the Mission never reaches seven counters.
#[test]
fn a_vengeance_mission_that_never_crosses_counts_two_a_repetition() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat"],
        &[("Vengeance Mission", VENGEANCE_MISSION)],
        &[],
        &[20, 12],
        &[],
        Some(P1),
    );
    assert_eq!(board.offer_at(Some(&[21, 10])), Some(5));
    let after = taken(board.state(), 5);
    assert_eq!(lives(&after)[1], 0);
    assert_eq!(winner(&after), Some(P0));
}

/// CR 603.3b + CR 603.3d: Blood Artist ("Whenever this creature or another creature dies,
/// target player loses 1 life and you gain 1 life.") aimed at its controller beside Zulaport and
/// Phial on two seats: a death asks P0 to order the two triggers and then Blood Artist's target,
/// whose answer finishes the batch with its ordering marker gone at the priority frame that follows.
#[test]
fn a_trigger_batch_finished_by_its_target_prompt_leaves_no_ordering_marker() {
    let Some(db) = shared_card_db() else { return };
    let board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat", "Blood Artist", "Phial of Galadriel"],
        &[],
        &[],
        &[7, 20],
        &[],
        Some(P0),
    );
    let score = board.score();
    let mut runner = board.runner;
    let ephemeral = |state: &GameState| {
        state
            .decision_templates
            .iter()
            .filter(|template| template.key.is_ephemeral())
            .count()
    };
    cast(
        &mut runner,
        board.gravecrawler,
        vec![],
        CastPaymentMode::Auto,
    );
    settle(&mut runner, &score);
    let index = ability(runner.state(), board.altar, true);
    activate(&mut runner, board.altar, index);
    let mut prompts = Vec::new();
    while !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        prompts.push((
            runner.state().waiting_for.variant_name(),
            ephemeral(runner.state()),
        ));
        let best = engine::ai_support::legal_actions(runner.state())
            .into_iter()
            .filter(|action| !matches!(action, GameAction::PassPriority | GameAction::CancelCast))
            .enumerate()
            .max_by_key(|(at, action)| (score(action), std::cmp::Reverse(*at)))
            .map(|(_, action)| action)
            .expect("an answer");
        act(&mut runner, best);
    }
    assert!(
        prompts.ends_with(&[("OrderTriggers", 0), ("TriggerTargetSelection", 1)]),
        "reach: the chosen order marks the batch until its target prompt: {prompts:?}"
    );
    let state = runner.state();
    let triggers = state
        .stack
        .iter()
        .filter(|entry| matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .count();
    assert_eq!(triggers, 2, "reach: the batch holds both triggers");
    assert_eq!(ephemeral(state), 0, "{:?}", state.decision_templates);
}

/// CR 603.3b + CR 733.2a: on that board from P0 at 7, P1 loses 1 a repetition to Zulaport and
/// Blood Artist's loss and gain cancel on P0, so each offer counts P1's life and the take wins.
#[test]
fn an_ordered_and_targeted_trigger_batch_is_offered_and_taken() {
    let Some(db) = shared_card_db() else { return };
    let mut board = AltarLoop::new(
        db,
        &["Zulaport Cutthroat", "Blood Artist", "Phial of Galadriel"],
        &[],
        &[],
        &[7, 20],
        &[],
        Some(P0),
    );
    let offers = board.offers(2);
    assert_eq!(offers, vec![(19, vec![8, 19]), (18, vec![9, 18])]);
    let count = board.offer_at(None).expect("the next offer");
    let after = taken(board.state(), count);
    assert_eq!(lives(&after)[1], 0);
    assert_eq!(winner(&after), Some(P0));
}

/// CR 733.2a + CR 603.3d: Blood Artist and Phial on four seats from P0 at 1, aimed at P1: the
/// counting run is published only beside a larger threshold reach, so the offer keeps the
/// opponents' summed life, 59, and the take wins.
#[test]
fn a_four_seat_blood_artist_period_keeps_its_threshold_reach() {
    let Some(db) = shared_card_db() else { return };
    let runner = four_seat_altar_offer(
        db,
        &["Blood Artist", "Phial of Galadriel"],
        &[],
        None,
        &[(P0, 1)],
        P1,
    );
    let state = runner.state();
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("no offer: {:?}", latest_verdict(state));
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(59));
    assert_eq!(lives(state), vec![3, 19, 20, 20]);
    let after = taken(state, 59);
    assert_eq!(lives(&after), vec![64, 0, 0, 0]);
    assert_eq!(winner(&after), Some(P0));
}

/// CR 603.3b + CR 603.3d + CR 704.5a: Zulaport Cutthroat beside Extractor Demon ("Whenever
/// another creature leaves the battlefield, you may have target player mill two cards.") on four
/// seats, the record aiming the Demon at P1: each repetition every opponent loses 1 to Zulaport
/// and P0 gains 1, and the mill costs no life. From lives 21, 19, 19, 19 the count is 19, and
/// the take ends the game with P0 at 40.
#[test]
fn an_ordered_optional_target_batch_on_four_seats_is_offered_and_taken() {
    let Some(db) = shared_card_db() else { return };
    let runner = four_seat_altar_offer(
        db,
        &["Zulaport Cutthroat", "Extractor Demon"],
        &[],
        None,
        &[],
        P1,
    );
    let state = runner.state();
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("no offer: {:?}", latest_verdict(state));
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(19));
    assert_eq!(lives(state), vec![21, 19, 19, 19]);
    let after = taken(state, 19);
    assert_eq!(lives(&after), vec![40, 0, 0, 0]);
    assert_eq!(winner(&after), Some(P0));
}

/// Drives the Altar + Gravecrawler period `cycles` times, handing each offer to `offered` and then
/// declining it; stops early once a hand-driven Gravecrawler cast is refused.
fn altar_offers(
    runner: &mut GameRunner,
    altar: ObjectId,
    gravecrawler: ObjectId,
    cycles: usize,
    mut offered: impl FnMut(&GameState),
) {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for _ in 0..cycles {
        for activates in [false, true] {
            if activates {
                let index = ability(runner.state(), altar, true);
                activate(runner, altar, index);
            } else {
                let card_id = runner.state().objects[&gravecrawler].card_id;
                let cast = GameAction::CastSpell {
                    object_id: gravecrawler,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                };
                if runner.act(cast).is_err() {
                    return;
                }
            }
            settle(runner, &score);
            while is_offer(runner.state()) {
                offered(runner.state());
                act(runner, GameAction::DeclineShortcut);
                settle(runner, &score);
            }
        }
    }
}

/// Whether casting Gravecrawler by hand on `state` is refused.
fn gravecrawler_cast_refused(runner: &mut GameRunner, gravecrawler: ObjectId) -> bool {
    let card_id = runner.state().objects[&gravecrawler].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: gravecrawler,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err()
}

fn offered_fixed(state: &GameState) -> u32 {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("an offer, got {:?}", state.waiting_for);
    };
    fixed(&schema.iteration_count)
}

/// CR 603.3b + CR 704.5a + CR 733.2a: beside Aetherflux Reservoir ("Whenever you cast a spell, you
/// gain 1 life for each spell you've cast this turn.") with P0 at 8, Rug of Smothering's ("Whenever
/// a player casts a spell, they lose 1 life for each spell they've cast this turn.") loss resolves
/// before the equal gain, so the eighth spell this turn eliminates P0: the offer stops short of it,
/// a take leaves P0 at 8, and one more cast ends the game for P1.
#[test]
fn a_net_zero_life_series_that_dips_is_offered_only_up_to_the_dip() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let payoffs = [
        "Genesis Chamber",
        "Aetherflux Reservoir",
        "Rug of Smothering",
    ];
    let board = || {
        let (mut runner, altar, gravecrawler) = altar_board(None, db);
        for payoff in payoffs {
            place(runner.state_mut(), P0, payoff, db);
        }
        runner.state_mut().players[0].life = 8;
        (runner, altar, gravecrawler)
    };
    let (mut runner, altar, gravecrawler) = board();
    let frames = frames_after_warm_up(&mut runner, |r| altar_cycle(r, altar, gravecrawler));
    let [s0, s1, s2] = &frames;
    assert_eq!(
        engine::analysis::repetition_delta::foreign_breakpoint_for_tests([s0, s1, s2], P0, 20),
        Some(5),
        "reach: the loss arm names P0"
    );
    let (mut runner, altar, gravecrawler) = board();
    let mut counts = Vec::new();
    altar_offers(&mut runner, altar, gravecrawler, 3, |state| {
        let n = offered_fixed(state);
        counts.push(n);
        let mut after = GameRunner::from_state(state.clone());
        take(&mut after, n);
        assert_eq!(after.state().players[0].life, 8, "after a take of {n}");
        cast(&mut after, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut after, &|_: &GameAction| 0);
        assert_eq!(eliminated(after.state()), vec![P0], "after a take of {n}");
        assert_eq!(winner(after.state()), Some(P1), "after a take of {n}");
    });
    assert_eq!(counts, vec![6, 5, 4]);
}

/// CR 101.2 + CR 733.2a: Ward of Bones ("Each opponent who controls more creatures than you can't
/// cast creature spells.") under P1 forbids Gravecrawler once Genesis Chamber's Myr put P0 past
/// P1's Grizzly Bears, so each offer stops at the last legal cast and the next cast is refused.
#[test]
fn a_per_player_prohibition_crossing_bounds_the_offer() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    for (bears, expected) in [(5, vec![4, 3, 2]), (7, vec![6, 5, 4, 3, 2])] {
        let (mut runner, altar, gravecrawler) = altar_board(None, db);
        place(runner.state_mut(), P0, "Genesis Chamber", db);
        place(runner.state_mut(), P1, "Ward of Bones", db);
        for _ in 0..bears {
            place(runner.state_mut(), P1, "Grizzly Bears", db);
        }
        let mut counts = Vec::new();
        altar_offers(&mut runner, altar, gravecrawler, 8, |state| {
            let n = offered_fixed(state);
            counts.push(n);
            let mut after = GameRunner::from_state(state.clone());
            take(&mut after, n);
            assert!(
                gravecrawler_cast_refused(&mut after, gravecrawler),
                "{bears} Bears: the cast after a take of {n}"
            );
        });
        assert_eq!(counts, expected, "{bears} Bears");
    }
}

/// CR 101.2: the same board without Ward of Bones has no crossing, so each frame offers the
/// budget while P0's creatures pass P1's.
#[test]
fn the_prohibition_board_without_its_prohibition_keeps_the_budget() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    place(runner.state_mut(), P0, "Genesis Chamber", db);
    for _ in 0..7 {
        place(runner.state_mut(), P1, "Grizzly Bears", db);
    }
    let mut offers = Vec::new();
    altar_offers(&mut runner, altar, gravecrawler, 3, |state| {
        offers.push((
            offered_fixed(state),
            controlled(state, P0, CoreType::Creature),
        ))
    });
    assert_eq!(offers, vec![(1000, 2), (1000, 3), (1000, 4)]);
    // CR 733.2c: its take of 1000 delivers, a Myr from Genesis Chamber each repetition.
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    place(runner.state_mut(), P0, "Genesis Chamber", db);
    for _ in 0..7 {
        place(runner.state_mut(), P1, "Grizzly Bears", db);
    }
    altar_offers(&mut runner, altar, gravecrawler, 1, |state| {
        let creatures = controlled(state, P0, CoreType::Creature);
        let mut after = GameRunner::from_state(state.clone());
        take(&mut after, 1000);
        assert_eq!(
            controlled(after.state(), P0, CoreType::Creature),
            creatures + 1000
        );
    });
}

/// CR 111.10b + CR 733.2a: Shimmer Dragon's "As long as you control four or more artifacts, this
/// creature has hexproof." crosses in the first repetition beside Samwise Gamgee ("Whenever another
/// nontoken creature you control enters, create a Food token."), and nothing the period does reads
/// it, so the counting replay passes it and each frame keeps the budget.
#[test]
fn a_crossing_that_changes_nothing_keeps_the_budget() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let frames = altar_frames(
        &["Samwise Gamgee", "Shimmer Dragon"],
        &[],
        [&SWAMPS, &SWAMPS],
    );
    let [s0, s1, s2] = &frames;
    assert_eq!(
        engine::analysis::repetition_delta::foreign_breakpoint_for_tests([s0, s1, s2], P0, 100),
        Some(1),
        "reach: the hexproof watch crosses"
    );
    let (mut runner, altar, gravecrawler) = altar_board(None, db);
    for name in ["Samwise Gamgee", "Shimmer Dragon"] {
        place(runner.state_mut(), P0, name, db);
    }
    let mut counts = Vec::new();
    altar_offers(&mut runner, altar, gravecrawler, 3, |state| {
        counts.push(offered_fixed(state))
    });
    assert_eq!(counts, vec![1000; 3]);
}

/// The untapper of a Kiki-Jiki, Mirror Breaker + Dryad Arbor board.
#[derive(Clone, Copy, Debug)]
enum Untapper {
    /// Intruder Alarm: "Creatures don't untap during their controllers' untap steps. / Whenever a
    /// creature enters, untap all creatures."
    Alarm,
    /// Retreat to Coralhelm: "Landfall — Whenever a land you control enters, choose one — / • You
    /// may tap or untap target creature. / • Scry 1."
    Retreat,
}

/// A Kiki-Jiki, Mirror Breaker ("{T}: Create a token that's a copy of target nonlegendary creature
/// you control, except it has haste. Sacrifice it at the beginning of the next end step.") board:
/// each repetition copies Dryad Arbor, a land creature, so one land and one creature enter, and
/// the untapper untaps Kiki-Jiki.
#[derive(Clone, Copy, Debug)]
struct KikiBoard {
    untapper: Untapper,
    forests: usize,
    /// Scute Swarm: "Landfall — Whenever a land you control enters, create a 1/1 green Insect
    /// creature token. If you control six or more lands, create a token that's a copy of this
    /// creature instead."
    scute: bool,
    p0: &'static [&'static str],
    lives: [i32; 2],
    p1_library: usize,
}

impl KikiBoard {
    const fn new(
        untapper: Untapper,
        forests: usize,
        scute: bool,
        p0: &'static [&'static str],
    ) -> Self {
        Self {
            untapper,
            forests,
            scute,
            p0,
            lives: [20, 20],
            p1_library: 300,
        }
    }
}

/// A Kiki-Jiki board's runner, with Kiki-Jiki and Dryad Arbor.
struct KikiRun {
    runner: GameRunner,
    kiki: ObjectId,
    arbor: ObjectId,
    untap: ObjectId,
    /// Each repetition's trigger targets in prompt order; past its end, the untap target.
    aims: Vec<ObjectId>,
    aimed: usize,
}

fn kiki_run(board: KikiBoard) -> KikiRun {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let arbor = scenario.add_real_card(P0, "Dryad Arbor", Zone::Battlefield, db);
    if board.scute {
        scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    }
    let untapper = match board.untapper {
        Untapper::Alarm => "Intruder Alarm",
        Untapper::Retreat => "Retreat to Coralhelm",
    };
    scenario.add_real_card(P0, untapper, Zone::Battlefield, db);
    for name in board.p0 {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    for _ in 0..board.forests {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    for _ in 0..board.p1_library {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for (player, life) in runner.state_mut().players.iter_mut().zip(board.lives) {
        player.life = life;
    }
    let untap = match board.untapper {
        Untapper::Alarm => arbor,
        Untapper::Retreat => kiki,
    };
    KikiRun {
        runner,
        kiki,
        arbor,
        untap,
        aims: Vec::new(),
        aimed: 0,
    }
}

impl KikiRun {
    /// Answers every prompt until the stack is empty at P0's priority or an offer stands; whether
    /// it is an offer. Kiki-Jiki copies Dryad Arbor, triggers aim as [`KikiRun::aims`] says, and
    /// triggers are put on the stack in printed order.
    fn settle(&mut self) -> bool {
        let pick = |legal: &[TargetRef], preferred: ObjectId| {
            let preferred = TargetRef::Object(preferred);
            if legal.contains(&preferred) {
                preferred
            } else {
                legal[0].clone()
            }
        };
        for _ in 0..20_000 {
            let action = match &self.runner.state().waiting_for {
                WaitingFor::LoopShortcut { .. } => return true,
                WaitingFor::GameOver { .. } => return false,
                WaitingFor::Priority { .. } if self.runner.state().stack.is_empty() => {
                    return false
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                },
                WaitingFor::AbilityModeChoice { .. } => {
                    GameAction::SelectModes { indices: vec![0] }
                }
                WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                    let aim = self.aims.get(self.aimed).copied().unwrap_or(self.untap);
                    self.aimed += 1;
                    GameAction::ChooseTarget {
                        target: Some(pick(&target_slots[0].legal_targets, aim)),
                    }
                }
                WaitingFor::TargetSelection { target_slots, .. } => GameAction::ChooseTarget {
                    target: Some(pick(&target_slots[0].legal_targets, self.arbor)),
                },
                WaitingFor::ChooseOneOfBranch { branches, .. } => GameAction::ChooseBranch {
                    index: branches
                        .iter()
                        .position(|branch| {
                            branch
                                .description
                                .as_deref()
                                .is_some_and(|text| text.to_lowercase().contains("untap"))
                        })
                        .unwrap_or(0),
                },
                other => panic!("unhandled prompt {}", other.variant_name()),
            };
            self.runner.act(action).expect("the answer applies");
        }
        panic!("the repetition did not settle");
    }

    /// One repetition by hand; whether it ended at an offer.
    fn repetition(&mut self) -> bool {
        self.aimed = 0;
        act(
            &mut self.runner,
            GameAction::ActivateAbility {
                source_id: self.kiki,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        self.settle()
    }
}

/// `board` driven by hand to its offer, which must stand after the `after`th repetition.
fn kiki_offered(board: KikiBoard, after: usize) -> KikiRun {
    let mut run = kiki_run(board);
    for repetition in 1..=after {
        let offered = run.repetition();
        assert_eq!(
            offered,
            repetition == after,
            "{board:?}: offered after repetition {repetition}"
        );
    }
    run
}

/// `board`'s offer after the `after`th repetition is `Fixed(count)`, and its take of `count`
/// delivers `count`; the runner after the take.
fn kiki_counted_row(board: KikiBoard, after: usize, count: u32) -> GameRunner {
    kiki_counted_offer(board, after, count).1
}

/// [`kiki_counted_row`], with the offer's [`announced_points`].
fn kiki_counted_offer(
    board: KikiBoard,
    after: usize,
    count: u32,
) -> (Vec<(String, Vec<String>)>, GameRunner) {
    let mut run = kiki_offered(board, after);
    assert_eq!(offered_fixed(run.runner.state()), count, "{board:?}");
    let points = announced_points(run.runner.state());
    assert_eq!(delivered_take(&mut run.runner, count).0, count, "{board:?}");
    (points, run.runner)
}

/// A take of `count`; what its last cost record delivered and applied.
fn delivered_take(runner: &mut GameRunner, count: u32) -> (u32, u32) {
    engine::game::perf_counters::reset_take_cost();
    take(runner, count);
    let records = engine::game::perf_counters::take_cost_records();
    let record = records.last().expect("the take records its cost");
    (record.delivered, record.applied)
}

/// The legal targets of each `AnnouncedTarget` point the offer publishes for `source`.
fn announced_by(points: &[(String, Vec<String>)], source: &str) -> Vec<Vec<String>> {
    points
        .iter()
        .filter(|(name, _)| name == source)
        .map(|(_, legal)| legal.clone())
        .collect()
}

/// Each `AnnouncedTarget` point the offer publishes: its source's name and its legal targets'.
fn announced_points(state: &GameState) -> Vec<(String, Vec<String>)> {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("no offer: {}", state.waiting_for.variant_name());
    };
    let name = |id: &ObjectId| state.objects[id].name.clone();
    schema
        .points
        .iter()
        .filter(|point| point.slot.point == ChoicePoint::AnnouncedTarget)
        .map(|point| {
            let YieldTarget::ThisObject { source_id, .. } = &point.slot.source else {
                panic!("an announced target's source is an object: {point:?}");
            };
            let DecisionPointKind::Targets { legal_targets, .. } = &point.kind else {
                panic!("an announced target publishes its targets: {point:?}");
            };
            let legal = legal_targets
                .iter()
                .map(|target| match target {
                    TargetRef::Object(id) => name(id),
                    TargetRef::Player(player) => format!("{player:?}"),
                })
                .collect();
            (name(source_id), legal)
        })
        .collect()
}

/// The `counter`s on the nontoken permanent named `name`.
fn card_counters(state: &GameState, name: &str, counter: CounterType) -> u32 {
    let id = state
        .battlefield
        .iter()
        .find(|id| state.objects[*id].name == name && !state.objects[*id].is_token)
        .unwrap_or_else(|| panic!("no {name}"));
    state.objects[id]
        .counters(Reader::Outside)
        .get(&counter)
        .copied()
        .unwrap_or(0)
}

fn quest() -> CounterType {
    CounterType::Generic("quest".to_string())
}

/// `board`'s offer after the first repetition is `Fixed(1000)` with `axes` unbounded.
fn kiki_unbounded_row(board: KikiBoard, axes: &[ResourceAxis]) -> KikiRun {
    let run = kiki_offered(board, 1);
    let (count, _, certificate) = offered_parts(&run.runner);
    assert_eq!(count, IterationCount::Fixed(1000), "{board:?}");
    assert_eq!(certificate.unbounded, axes, "{board:?}");
    run
}

fn named_on_battlefield(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[*id].name == name)
        .count()
}

const SCUTE_ONLY: &[&str] = &[];

// The counts below that the cards do not set end where a repetition exceeds the counting replay's
// 512-beat budget (`CYCLE_BEATS`), which is their authority.

/// CR 733.2a: the Scute Swarm boards cross six lands after the measured pair, and the offer is
/// the count the counting replay's budget reaches, which the take delivers in full.
#[test]
fn f1_a_scute_offer_under_intruder_alarm_is_delivered_in_full() {
    kiki_counted_row(KikiBoard::new(Untapper::Alarm, 1, true, SCUTE_ONLY), 1, 9);
}

#[test]
fn f1_a_scute_offer_under_retreat_to_coralhelm_is_delivered_in_full() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 1, true, SCUTE_ONLY),
        1,
        10,
    );
}

const TREMORS: &[&str] = &["Impact Tremors"];
const CARNIVAL: &[&str] = &["Carnival of Souls"];
const GEOPEDE: &[&str] = &["Tunneling Geopede"];
const KONRAD_CRAB: &[&str] = &["Syr Konrad, the Grim", "Ruin Crab"];

/// CR 704.5a + CR 104.2a: Impact Tremors ("Whenever a creature you control enters, this
/// enchantment deals 1 damage to each opponent.") takes P1 from 58 to 0 within the count, so the
/// take ends the game with P0 the winner.
fn tremors_row(untapper: Untapper, forests: usize, count: u32) {
    let board = KikiBoard {
        lives: [20, 60],
        ..KikiBoard::new(untapper, forests, true, TREMORS)
    };
    let runner = kiki_counted_row(board, 1, count);
    assert_eq!(runner.state().players[1].life, 0, "{board:?}");
    assert_eq!(winner(runner.state()), Some(P0), "{board:?}");
}

#[test]
fn b11_impact_tremors_retreat_two_forests() {
    tremors_row(Untapper::Retreat, 2, 7);
}

#[test]
fn b11_impact_tremors_retreat_three_forests() {
    tremors_row(Untapper::Retreat, 3, 6);
}

#[test]
fn b11_impact_tremors_alarm_two_forests() {
    tremors_row(Untapper::Alarm, 2, 7);
}

/// CR 704.5a: Carnival of Souls ("Whenever a creature enters, you lose 1 life and add {B}.") takes
/// P0 from 58 down by each creature entering; the count is the last repetition that leaves P0
/// above 0.
fn carnival_row(untapper: Untapper, forests: usize, count: u32) {
    let board = KikiBoard {
        lives: [60, 20],
        ..KikiBoard::new(untapper, forests, true, CARNIVAL)
    };
    let runner = kiki_counted_row(board, 1, count);
    let state = runner.state();
    assert!(state.players[0].life > 0, "{board:?}");
    assert!(state.game_end.is_none(), "{board:?}");
}

#[test]
fn b11_carnival_of_souls_retreat_two_forests() {
    carnival_row(Untapper::Retreat, 2, 6);
}

#[test]
fn b11_carnival_of_souls_retreat_three_forests() {
    carnival_row(Untapper::Retreat, 3, 5);
}

#[test]
fn b11_carnival_of_souls_alarm_two_forests() {
    carnival_row(Untapper::Alarm, 2, 6);
}

/// Tunneling Geopede ("Landfall — Whenever a land you control enters, this creature deals 1 damage
/// to each opponent.") deals P1 1 a repetition from 59, and the budget ends the count first.
fn geopede_row(untapper: Untapper, forests: usize, count: u32) {
    let board = KikiBoard {
        lives: [20, 60],
        ..KikiBoard::new(untapper, forests, true, GEOPEDE)
    };
    let runner = kiki_counted_row(board, 1, count);
    assert_eq!(
        runner.state().players[1].life,
        59 - count as i32,
        "{board:?}"
    );
}

#[test]
fn b11_tunneling_geopede_retreat_two_forests() {
    geopede_row(Untapper::Retreat, 2, 9);
}

#[test]
fn b11_tunneling_geopede_retreat_three_forests() {
    geopede_row(Untapper::Retreat, 3, 8);
}

#[test]
fn b11_tunneling_geopede_alarm_two_forests() {
    geopede_row(Untapper::Alarm, 2, 8);
}

/// Syr Konrad, the Grim ("Whenever another creature dies, or a creature card is put into a
/// graveyard from anywhere other than the battlefield, or a creature card leaves your graveyard,
/// Syr Konrad deals 1 damage to each opponent.") beside Ruin Crab ("Landfall — Whenever a land you
/// control enters, each opponent mills three cards."), milling P1's Forests.
#[test]
fn b11_konrad_and_ruin_crab_retreat_three_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 3, true, KONRAD_CRAB),
        1,
        8,
    );
}

#[test]
fn b11_konrad_and_ruin_crab_alarm_three_forests() {
    kiki_counted_row(KikiBoard::new(Untapper::Alarm, 3, true, KONRAD_CRAB), 1, 7);
}

/// CR 733.2a: a stall-prone board is counted, never left undecided.
#[test]
fn b11_konrad_and_ruin_crab_retreat_two_forests_is_counted() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 2, true, KONRAD_CRAB),
        1,
        9,
    );
}

#[test]
fn b11_konrad_and_ruin_crab_alarm_two_forests_is_counted() {
    kiki_counted_row(KikiBoard::new(Untapper::Alarm, 2, true, KONRAD_CRAB), 1, 8);
}

const SPOREMOUND_SUPPORT: &[&str] = &["Sporemound", "Support Mission"];
const SUPPORT_AXES: &[ResourceAxis] = &[
    ResourceAxis::Counter(CounterClass::Plus1Plus1, ObjectClass::Creature),
    ResourceAxis::Counter(CounterClass::Other, ObjectClass::Other),
    ResourceAxis::TokensCreated,
];

/// CR 733.1b: Sporemound ("Landfall — Whenever a land you control enters, create a 1/1 green
/// Saproling creature token.") beside Support Mission ("Whenever a creature you control enters, put
/// a quest counter on this enchantment. Put a +1/+1 counter on that creature. If this enchantment
/// has five or more quest counters on it, instead put two +1/+1 counters on that creature.") stays
/// linear past its crossing, so the counting replay counts the budget without performing it and
/// the offer keeps its unbounded axes; the take of 1000 makes 1000 Saprolings.
fn sporemound_support_take_row(untapper: Untapper) {
    let board = KikiBoard::new(untapper, 1, false, SPOREMOUND_SUPPORT);
    let before = engine::game::perf_counters::period_batch_counters();
    let mut run = kiki_unbounded_row(board, SUPPORT_AXES);
    let offer = engine::game::perf_counters::period_batch_counters().since(before);
    assert_eq!(
        offer.applied, 0,
        "reach: the counting replay closed: {offer:?}"
    );
    let saprolings = named_on_battlefield(run.runner.state(), "Saproling");
    take(&mut run.runner, 1000);
    assert_eq!(
        named_on_battlefield(run.runner.state(), "Saproling"),
        saprolings + 1000
    );
}

#[test]
fn b11_sporemound_and_support_mission_alarm_take_of_1000() {
    sporemound_support_take_row(Untapper::Alarm);
}

#[test]
fn b11_sporemound_and_support_mission_retreat_take_of_1000() {
    sporemound_support_take_row(Untapper::Retreat);
}

const IMAGO_KONRAD_CRAB: &[&str] = &[
    "Sporemound",
    "Genemorph Imago",
    "Syr Konrad, the Grim",
    "Ruin Crab",
];

/// CR 701.17b + CR 733.2a: beside Sporemound, Genemorph Imago ("Flying / Landfall — Whenever a land
/// you control enters, target creature has base power and toughness 3/3 until end of turn. If you
/// control six or more lands, that creature has base power and toughness 6/6 until end of turn
/// instead.") and Konrad + Ruin Crab: P1's library end is the mill's own axis, so the offer keeps
/// `Fixed(1000)`, and the take of 1000 makes 1000 Saprolings and empties P1's library.
fn imago_konrad_crab_row(forests: usize) {
    let board = KikiBoard::new(Untapper::Retreat, forests, false, IMAGO_KONRAD_CRAB);
    let mut run = kiki_unbounded_row(
        board,
        &[ResourceAxis::LibraryDelta(P1), ResourceAxis::TokensCreated],
    );
    let saprolings = named_on_battlefield(run.runner.state(), "Saproling");
    engine::game::perf_counters::reset_take_cost();
    take(&mut run.runner, 1000);
    let records = engine::game::perf_counters::take_cost_records();
    let record = records.last().expect("a take record");
    assert!(record.applied > 0, "reach: {record:?}");
    let state = run.runner.state();
    assert_eq!(record.delivered, 1000);
    assert_eq!(named_on_battlefield(state, "Saproling"), saprolings + 1000);
    assert_eq!(state.players[1].library.len(), 0);
}

#[test]
fn b11_imago_konrad_and_ruin_crab_two_forests_take_of_1000() {
    imago_konrad_crab_row(2);
}

#[test]
fn b11_imago_konrad_and_ruin_crab_three_forests_take_of_1000() {
    imago_konrad_crab_row(3);
}

/// CR 611.2a + CR 514.2: each repetition's Genemorph Imago effect lasts until the cleanup step,
/// so the transient effects grow one a repetition beside Sporemound's Saprolings; each target
/// enumeration reads them once, and the take of 1000 finishes.
#[test]
fn a_take_whose_transient_effects_grow_finishes() {
    let board = KikiBoard::new(
        Untapper::Retreat,
        1,
        false,
        &["Sporemound", "Genemorph Imago"],
    );
    let mut run = kiki_unbounded_row(board, &[ResourceAxis::TokensCreated]);
    let saprolings = named_on_battlefield(run.runner.state(), "Saproling");
    engine::game::perf_counters::reset_take_cost();
    take(&mut run.runner, 1000);
    let records = engine::game::perf_counters::take_cost_records();
    let record = records.last().expect("a take record");
    assert!(record.applied > 0, "reach: {record:?}");
    let state = run.runner.state();
    assert!(state.transient_continuous_effects.len() > 1000, "reach");
    assert_eq!(record.delivered, 1000);
    assert_eq!(named_on_battlefield(state, "Saproling"), saprolings + 1000);
}

/// The boards beside B11's rows: each Scute Swarm count ends at the counting replay's budget.
#[test]
fn beside_b11_scute_and_toggo_retreat_one_forest() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 1, true, &["Toggo, Goblin Weaponsmith"]),
        2,
        10,
    );
}

#[test]
fn beside_b11_scute_and_toggo_retreat_three_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 3, true, &["Toggo, Goblin Weaponsmith"]),
        1,
        8,
    );
}

#[test]
fn beside_b11_scute_and_cathars_crusade_retreat_one_forest() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 1, true, &["Cathars' Crusade"]),
        2,
        9,
    );
}

#[test]
fn beside_b11_scute_and_cathars_crusade_alarm_two_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Alarm, 2, true, &["Cathars' Crusade"]),
        1,
        8,
    );
}

#[test]
fn beside_b11_scute_and_support_mission_retreat_no_forest() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 0, true, &["Support Mission"]),
        1,
        10,
    );
}

#[test]
fn beside_b11_scute_and_support_mission_retreat_one_forest() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 1, true, &["Support Mission"]),
        1,
        9,
    );
}

#[test]
fn beside_b11_scute_and_support_mission_retreat_three_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 3, true, &["Support Mission"]),
        1,
        7,
    );
}

#[test]
fn beside_b11_scute_and_support_mission_alarm_one_forest() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Alarm, 1, true, &["Support Mission"]),
        1,
        9,
    );
}

#[test]
fn beside_b11_scute_and_jetmir_alarm_two_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Alarm, 2, true, &["Jetmir, Nexus of Revels"]),
        1,
        8,
    );
}

#[test]
fn beside_b11_scute_and_jetmir_retreat_one_forest() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 1, true, &["Jetmir, Nexus of Revels"]),
        1,
        10,
    );
}

#[test]
fn beside_b11_scute_and_jetmir_retreat_three_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Retreat, 3, true, &["Jetmir, Nexus of Revels"]),
        1,
        8,
    );
}

#[test]
fn beside_b11_scute_and_soul_warden_alarm_two_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Alarm, 2, true, &["Soul Warden"]),
        1,
        8,
    );
}

#[test]
fn beside_b11_scute_soul_warden_and_angel_of_vitality_alarm_two_forests() {
    kiki_counted_row(
        KikiBoard::new(
            Untapper::Alarm,
            2,
            true,
            &["Soul Warden", "Angel of Vitality"],
        ),
        1,
        8,
    );
}

#[test]
fn beside_b11_scute_and_chatterfang_alarm_two_forests() {
    kiki_counted_row(
        KikiBoard::new(Untapper::Alarm, 2, true, &["Chatterfang, Squirrel General"]),
        1,
        8,
    );
}

/// CR 603.3d + CR 733.2a: Earthbender Ascension ("When you do, if it has four or more quest
/// counters on it, put a +1/+1 counter on target creature you control.") targets on each Dryad
/// Arbor copy's landfall once it has four quest counters; the record never made that choice, so the
/// offer publishes it as a point the take answers.
fn earthbender_row(untapper: Untapper, forests: usize, scutes: usize) {
    let (points, runner) = kiki_counted_offer(
        KikiBoard::new(untapper, forests, true, &["Earthbender Ascension"]),
        1,
        8,
    );
    assert_eq!(
        announced_by(&points, "Earthbender Ascension"),
        [["Kiki-Jiki, Mirror Breaker"]]
    );
    let state = runner.state();
    assert_eq!(
        (
            card_counters(state, "Kiki-Jiki, Mirror Breaker", CounterType::Plus1Plus1),
            card_counters(state, "Earthbender Ascension", quest()),
            named_on_battlefield(state, "Scute Swarm"),
        ),
        (6, 9, scutes)
    );
}

#[test]
fn beside_b11_scute_and_earthbender_ascension_alarm_two_forests() {
    earthbender_row(Untapper::Alarm, 2, 128);
}

#[test]
fn beside_b11_scute_and_earthbender_ascension_retreat_three_forests() {
    earthbender_row(Untapper::Retreat, 3, 256);
}

/// CR 603.3d: Rosie Cotton ("Whenever you create a token, put a +1/+1 counter on target creature
/// you control other than Rosie Cotton.") aims each repetition's counter at Dryad Arbor, as the
/// record answered it.
#[test]
fn beside_b11_scute_and_rosie_cotton_alarm_two_forests() {
    let runner = kiki_counted_row(
        KikiBoard::new(Untapper::Alarm, 2, true, &["Rosie Cotton of South Lane"]),
        1,
        7,
    );
    let state = runner.state();
    assert_eq!(
        (
            card_counters(state, "Dryad Arbor", CounterType::Plus1Plus1),
            card_counters(state, "Kiki-Jiki, Mirror Breaker", CounterType::Plus1Plus1),
            named_on_battlefield(state, "Scute Swarm"),
        ),
        (73, 0, 64)
    );
}

/// CR 603.3d + CR 733.2a: without Scute Swarm, Earthbender Ascension's landfall target is still
/// the choice the record never made; the cards set no count, so the engine cap is offered, and the
/// take answers the published point and batches its repetitions.
#[test]
fn an_earthbender_ascension_period_without_scute_swarm_is_offered_the_cap_and_batched() {
    let mut run = kiki_offered(
        KikiBoard::new(Untapper::Alarm, 2, false, &["Earthbender Ascension"]),
        2,
    );
    assert_eq!(offered_fixed(run.runner.state()), 1000);
    assert_eq!(
        announced_by(
            &announced_points(run.runner.state()),
            "Earthbender Ascension"
        ),
        [["Kiki-Jiki, Mirror Breaker"]]
    );
    let (delivered, applied) = delivered_take(&mut run.runner, 12);
    assert_eq!(delivered, 12);
    assert!(applied > 0, "the take batches its repetitions");
    let state = run.runner.state();
    assert_eq!(
        (
            card_counters(state, "Kiki-Jiki, Mirror Breaker", CounterType::Plus1Plus1),
            card_counters(state, "Earthbender Ascension", quest()),
        ),
        (11, 14)
    );
}

/// CR 603.3d: under Parallel Lives ("If an effect would create one or more tokens under your
/// control, it creates twice that many of those tokens instead.") Rosie Cotton triggers twice a
/// repetition, aimed by hand at Dryad Arbor and then Kiki-Jiki; each recorded target is spent at
/// its own trigger, so the take keeps the split.
#[test]
fn a_parallel_lives_rosie_cotton_period_spends_each_recorded_target_at_its_own_trigger() {
    let mut run = kiki_run(KikiBoard::new(
        Untapper::Alarm,
        2,
        false,
        &["Rosie Cotton of South Lane", "Parallel Lives"],
    ));
    run.aims = vec![run.arbor, run.kiki];
    assert!(!run.repetition(), "not offered after repetition 1");
    assert!(run.repetition(), "offered after repetition 2");
    let counters = |state: &GameState| {
        (
            card_counters(state, "Kiki-Jiki, Mirror Breaker", CounterType::Plus1Plus1),
            card_counters(state, "Dryad Arbor", CounterType::Plus1Plus1),
        )
    };
    assert_eq!(offered_fixed(run.runner.state()), 1000);
    assert_eq!(counters(run.runner.state()), (2, 1));
    assert_eq!(delivered_take(&mut run.runner, 12).0, 12);
    assert_eq!(counters(run.runner.state()), (14, 13));
}

/// CR 603.3d + CR 733.2a: beside Rosie Cotton, whose targets the record answered, Earthbender
/// Ascension's landfall target is the only choice the record never made, so it alone is selected
/// and answered while Rosie's counters keep their recorded split.
#[test]
fn a_rosie_cotton_and_earthbender_ascension_period_selects_only_the_unrecorded_trigger() {
    let mut run = kiki_run(KikiBoard::new(
        Untapper::Alarm,
        2,
        true,
        &["Rosie Cotton of South Lane", "Earthbender Ascension"],
    ));
    run.aims = vec![run.arbor, run.kiki];
    assert!(run.repetition(), "offered after repetition 1");
    assert_eq!(offered_fixed(run.runner.state()), 7);
    assert_eq!(
        announced_by(
            &announced_points(run.runner.state()),
            "Earthbender Ascension"
        ),
        [["Kiki-Jiki, Mirror Breaker"]]
    );
    assert_eq!(delivered_take(&mut run.runner, 7).0, 7);
    let state = run.runner.state();
    assert_eq!(
        (
            card_counters(state, "Kiki-Jiki, Mirror Breaker", CounterType::Plus1Plus1),
            card_counters(state, "Dryad Arbor", CounterType::Plus1Plus1),
            card_counters(state, "Earthbender Ascension", quest()),
            named_on_battlefield(state, "Scute Swarm"),
        ),
        (13, 65, 8, 64)
    );
}

/// Sporemound + Support Mission has no bound at any Forest count; its take is V25's row.
fn sporemound_support_offer_row(untapper: Untapper, forests: usize, p0: &'static [&'static str]) {
    kiki_unbounded_row(KikiBoard::new(untapper, forests, false, p0), SUPPORT_AXES);
}

#[test]
fn beside_b11_sporemound_and_support_mission_retreat_two_forests() {
    sporemound_support_offer_row(Untapper::Retreat, 2, SPOREMOUND_SUPPORT);
}

#[test]
fn beside_b11_sporemound_and_support_mission_retreat_three_forests() {
    sporemound_support_offer_row(Untapper::Retreat, 3, SPOREMOUND_SUPPORT);
}

#[test]
fn beside_b11_sporemound_and_support_mission_retreat_four_forests() {
    sporemound_support_offer_row(Untapper::Retreat, 4, SPOREMOUND_SUPPORT);
}

#[test]
fn beside_b11_sporemound_and_support_mission_alarm_two_forests() {
    sporemound_support_offer_row(Untapper::Alarm, 2, SPOREMOUND_SUPPORT);
}

const SPOREMOUND_SUPPORT_KONRAD_CRAB: &[&str] = &[
    "Sporemound",
    "Support Mission",
    "Syr Konrad, the Grim",
    "Ruin Crab",
];

/// The same with Syr Konrad and Ruin Crab milling a 3500-card library.
fn sporemound_support_konrad_crab_row(untapper: Untapper) {
    let board = KikiBoard {
        p1_library: 3500,
        ..KikiBoard::new(untapper, 1, false, SPOREMOUND_SUPPORT_KONRAD_CRAB)
    };
    let run = kiki_offered(board, 1);
    assert_eq!(
        offered_parts(&run.runner).0,
        IterationCount::Fixed(1000),
        "{board:?}"
    );
}

#[test]
fn beside_b11_sporemound_support_konrad_and_ruin_crab_alarm() {
    sporemound_support_konrad_crab_row(Untapper::Alarm);
}

#[test]
fn beside_b11_sporemound_support_konrad_and_ruin_crab_retreat() {
    sporemound_support_konrad_crab_row(Untapper::Retreat);
}

/// Graveyard, library, black mana and spells cast this turn: what an escape loop moves.
fn breach_reading(state: &GameState) -> (usize, usize, usize, u32) {
    let p0 = &state.players[0];
    (
        p0.graveyard.len(),
        p0.library.len(),
        p0.mana_pool.count_color(ManaType::Black),
        state.spells_cast_this_turn,
    )
}

/// CR 702.138a + CR 733.2a: Underworld Breach ("Each nonland card in your graveyard has escape.
/// The escape cost is equal to the card's mana cost plus exile three other cards from your
/// graveyard.") lets Cabal Ritual ("Add {B}{B}{B}. / Threshold — Add {B}{B}{B}{B}{B} instead if
/// there are seven or more cards in your graveyard.") escape while three other cards remain to
/// exile. Lion's Eye Diamond and Brain Freeze are escaped once each first; at the offer the
/// graveyard holds Cabal Ritual and eleven other cards, so the escape is paid three times
/// (11 = 3 × 3 + 2) and a fourth finds two. The offer is that 3, and the take ends where three
/// escapes cast by hand end.
#[test]
fn a_breach_ritual_escape_is_offered_as_often_as_the_graveyard_pays_for_it() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let led = scenario.add_real_card(P0, "Lion's Eye Diamond", Zone::Graveyard, db);
    let freeze = scenario.add_real_card(P0, "Brain Freeze", Zone::Graveyard, db);
    let ritual = scenario.add_real_card(P0, "Cabal Ritual", Zone::Graveyard, db);
    for _ in 0..12 {
        scenario.add_real_card(P0, "Forest", Zone::Graveyard, db);
    }
    for seat in [P0, P1] {
        for _ in 0..80 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, ritual, false, vec![]),
            ManaUnit::new(ManaType::Black, ritual, false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let spells = [led, freeze, ritual];
    // Resolves what a cast leaves: an escape exiles lands, Lion's Eye Diamond makes blue, and every
    // other choice takes the first legal answer.
    let settle_cast = move |r: &mut GameRunner| {
        for _ in 0..400 {
            let st = r.state();
            match &st.waiting_for {
                WaitingFor::LoopShortcut { .. } | WaitingFor::GameOver { .. } => return,
                WaitingFor::Priority { .. } if st.stack.is_empty() => return,
                WaitingFor::Priority { .. } => {
                    r.pass_holding_team().expect("pass");
                }
                WaitingFor::PayCost { choices, count, .. } => {
                    let pick = choices
                        .iter()
                        .copied()
                        .filter(|id| !spells.contains(id))
                        .take(*count)
                        .collect::<Vec<_>>();
                    act(r, GameAction::SelectCards { cards: pick });
                }
                _ => {
                    let best = engine::ai_support::legal_actions(st)
                        .into_iter()
                        .filter(|a| {
                            !matches!(
                                a,
                                GameAction::PassPriority
                                    | GameAction::CancelCast
                                    | GameAction::DeclineShortcut
                                    | GameAction::DeclareShortcut { .. }
                                    | GameAction::UntapLandForMana { .. }
                                    | GameAction::UnspendPoolMana { .. }
                                    | GameAction::BackToManaPayment
                                    | GameAction::Concede { .. }
                            )
                        })
                        .enumerate()
                        .max_by_key(|(at, a)| {
                            (chooses_color(ManaType::Blue)(a), std::cmp::Reverse(*at))
                        })
                        .map(|(_, a)| a)
                        .unwrap_or(GameAction::PassPriority);
                    act(r, best);
                }
            }
        }
        panic!("the cast did not settle");
    };
    let escape_ritual = move |r: &mut GameRunner| {
        cast(r, ritual, vec![], CastPaymentMode::Auto);
        settle_cast(r);
    };

    cast(&mut runner, led, vec![], CastPaymentMode::Auto);
    settle_cast(&mut runner);
    let led_ability = ability(runner.state(), led, true);
    activate(&mut runner, led, led_ability);
    settle_cast(&mut runner);
    cast(&mut runner, freeze, vec![], CastPaymentMode::Auto);
    settle_cast(&mut runner);
    assert!(
        !is_offer(runner.state()),
        "no offer before the Ritual escape"
    );
    escape_ritual(&mut runner);
    assert_eq!(
        offered_parts(&runner).0,
        IterationCount::Fixed(3),
        "Cabal Ritual escapes three more times from eleven other cards"
    );
    assert_eq!(breach_reading(runner.state()), (12, 74, 6, 3));
    assert_eq!(stated_until(runner.state()), Some(2));

    let mut by_hand = GameRunner::from_state(runner.state().clone());
    act(&mut by_hand, GameAction::DeclineShortcut);
    by_hand.state_mut().loop_detection = LoopDetectionMode::Off;
    settle_cast(&mut by_hand);
    for _ in 0..3 {
        escape_ritual(&mut by_hand);
    }

    take(&mut runner, 3);
    assert_eq!(breach_reading(runner.state()), (3, 74, 11, 6));
    assert_eq!(
        breach_reading(runner.state()),
        breach_reading(by_hand.state())
    );
}

/// Board L: the Altar + Gravecrawler period beside Liliana the Repentant ("Whenever another
/// creature or planeswalker you control enters, mill two cards."), with `p0`'s and `p1`'s cards on
/// the battlefield, P0's library 40 Swamps with `library`'s cards at their offer depths (index 0 is
/// the top; the period's first cycle mills two cards before the offer) and P1's 10 Swamps; the
/// placed cards' ids, in order, and what `customize` returns.
fn board_l_with<T>(
    db: &CardDatabase,
    p0: &[&str],
    p1: &[&str],
    library: &[(&str, usize)],
    customize: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, (ObjectId, ObjectId), Vec<ObjectId>, T) {
    board_l_in(GameScenario::new(), db, p0, p1, library, customize)
}

/// Board L laid on `scenario` for P0 and P1.
fn board_l_in<T>(
    mut scenario: GameScenario,
    db: &CardDatabase,
    p0: &[&str],
    p1: &[&str],
    library: &[(&str, usize)],
    customize: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, (ObjectId, ObjectId), Vec<ObjectId>, T) {
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    for card in ["Swamp", "Liliana the Repentant"].iter().chain(p0) {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    for card in p1 {
        scenario.add_real_card(P1, card, Zone::Battlefield, db);
    }
    for (seat, cards) in [(P0, 40), (P1, 10)] {
        for _ in 0..cards {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let placed: Vec<ObjectId> = library
        .iter()
        .map(|(card, _)| scenario.add_real_card(P0, card, Zone::Library, db))
        .collect();
    let customized = customize(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for (&id, (_, depth)) in placed.iter().zip(library) {
        let library = &mut runner.state_mut().players[0].library;
        let at = library.index_of(&id).expect("placed in the library");
        library.remove(at);
        library.insert(depth + 2, id);
    }
    (runner, (altar, gravecrawler), placed, customized)
}

fn board_l(
    db: &CardDatabase,
    p0: &[&str],
    p1: &[&str],
    library: &[(&str, usize)],
) -> (GameRunner, (ObjectId, ObjectId), Vec<ObjectId>) {
    let (runner, pair, placed, ()) = board_l_with(db, p0, p1, library, |_| ());
    (runner, pair, placed)
}

/// Cycles board L's period at most eight times, to its first offer; whether one stands.
fn drive_board_l(runner: &mut GameRunner, (altar, gravecrawler): (ObjectId, ObjectId)) -> bool {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for _ in 0..8 {
        for activates in [false, true] {
            if !matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ) {
                return false;
            }
            if activates {
                let index = ability(runner.state(), altar, true);
                activate(runner, altar, index);
            } else {
                cast(runner, gravecrawler, vec![], CastPaymentMode::Auto);
            }
            settle(runner, &score);
            if is_offer(runner.state()) {
                return true;
            }
        }
    }
    false
}

/// A take of `count` from `runner`'s offer, batched and with every repetition performed, which
/// must reach one board: the batched board, and its one take's delivered, performed and applied
/// repetitions.
fn taken_split(runner: &GameRunner, count: u32) -> (GameState, (u32, usize, u32)) {
    let (state, (), records) = crate::loop_shortcut::taken_both_ways(runner.state(), |state| {
        let mut taken = GameRunner::from_state(state.clone());
        take(&mut taken, count);
        *state = taken.state().clone();
    });
    let [record] = &records[..] else {
        panic!("one take, got {}", records.len());
    };
    (
        state,
        (record.delivered, record.cycles.len(), record.applied),
    )
}

/// CR 701.24a + CR 614.1a + CR 733.1b: Emrakul, the Aeons Torn ("When Emrakul is put into a
/// graveyard from anywhere, its owner shuffles their graveyard into their library.") ends the
/// segment of the repetition that mills it, which is performed, and the segment after the shuffle
/// is measured afresh and applied; Darksteel Colossus ("If Darksteel Colossus would be put into a
/// graveyard from anywhere, reveal Darksteel Colossus and shuffle it into its owner's library
/// instead.") does the same by replacement.
#[test]
fn a_shuffle_back_ends_a_liliana_take_segment_and_the_next_is_measured_afresh() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pair, _) = board_l(db, &[], &[], &[]);
    assert!(
        drive_board_l(&mut runner, pair),
        "reach: all Swamps is offered"
    );
    assert_eq!(taken_split(&runner, 15).1, (15, 3, 12), "reach: all Swamps");
    for (card, depth) in [("Emrakul, the Aeons Torn", 16), ("Darksteel Colossus", 18)] {
        let (mut runner, pair, placed) = board_l(db, &[], &[], &[(card, depth)]);
        assert!(drive_board_l(&mut runner, pair), "{card}: offered");
        let library = &runner.state().players[0].library;
        assert_eq!(library.index_of(&placed[0]), Some(depth), "{card}");
        // CR 701.24a: Emrakul's shuffle-back is not admitted, so the repetition milling it ends
        // its walk there.
        if card == "Emrakul, the Aeons Torn" {
            let milled = depth / 2 + 1;
            let walks = repetition_walks(&runner, milled as u32);
            assert_eq!(walks[milled - 1], (Some(1), 0));
            assert_eq!(walks[milled - 2], (None, 0), "reach");
        }
        let (state, split) = taken_split(&runner, 15);
        assert_eq!(split, (15, 7, 8), "{card}");
        assert_eq!(state.objects[&placed[0]].zone, Zone::Library, "{card}");
    }
}

/// CR 701.17a + CR 603.3b + CR 733.2a: Slogurk, the Overslime ("Whenever a land card is put into
/// your graveyard from anywhere, put a +1/+1 counter on Slogurk.") under P0 grows by one for each
/// Swamp Liliana mills, so the offer stands; the repetition that mills Emrakul, the Aeons Torn
/// ("When Emrakul is put into a graveyard from anywhere, its owner shuffles their graveyard into
/// their library.") puts both triggers on the stack together, an order P0 chooses that the
/// accepted sequence never answered, so the take is performed to that order and P0 is asked it.
#[test]
fn a_counter_writer_beside_a_shuffle_back_stops_the_take_before_it() {
    let Some(db) = shared_card_db() else { return };
    for depth in [8usize, 16] {
        let (mut runner, pair, placed) = board_l(
            db,
            &["Slogurk, the Overslime"],
            &[],
            &[("Emrakul, the Aeons Torn", depth)],
        );
        assert!(drive_board_l(&mut runner, pair), "{depth}: offered");
        let slogurk = |state: &GameState| {
            card_counters(state, "Slogurk, the Overslime", CounterType::Plus1Plus1)
        };
        let before = slogurk(runner.state());
        let (state, split) = taken_split(&runner, 15);
        assert_eq!(split, (depth as u32 / 2, depth, 0), "{depth}");
        assert_eq!(
            state.objects[&placed[0]].zone,
            Zone::Graveyard,
            "{depth}: Emrakul is milled"
        );
        assert_eq!(slogurk(&state) - before, depth as u32, "{depth}");
        assert!(
            matches!(&state.waiting_for, WaitingFor::OrderTriggers { player: P0, triggers }
                if triggers.len() == 2),
            "{depth}: {:?}",
            state.waiting_for
        );
        let answered =
            crate::wba_loop_firewall_interposition::answer_terminal_beat(&state, "trigger order");
        assert!(
            matches!(answered.waiting_for, WaitingFor::Priority { player: P0 }),
            "{depth}: {:?}",
            answered.waiting_for
        );
        assert_eq!(
            stack_sources(&answered).len() - stack_sources(&state).len(),
            2,
            "{depth}: both triggers are stacked"
        );
    }
}

/// CR 701.24a + CR 733.1b: an Emrakul milled in the take's third repetition reorders the library
/// early; the segment after the shuffle still batches.
#[test]
fn the_segment_after_an_early_liliana_shuffle_back_batches() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pair, placed) = board_l(db, &[], &[], &[("Emrakul, the Aeons Torn", 4)]);
    assert!(drive_board_l(&mut runner, pair), "offered");
    assert_eq!(
        runner.state().players[0].library.index_of(&placed[0]),
        Some(4)
    );
    let (state, split) = taken_split(&runner, 15);
    assert_eq!(split, (15, 7, 8));
    assert_eq!(state.objects[&placed[0]].zone, Zone::Library);
}

/// CR 701.17a + CR 701.24a: an Emrakul that is the library's last card is milled alone by its
/// repetition, which shuffles the graveyard back before the next.
#[test]
fn a_liliana_shuffle_back_from_the_last_card_ends_its_segment() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pair, placed) = board_l(db, &[], &[], &[("Emrakul, the Aeons Torn", 38)]);
    assert!(drive_board_l(&mut runner, pair), "offered");
    let library = &runner.state().players[0].library;
    assert_eq!(
        (library.index_of(&placed[0]), library.len()),
        (Some(38), 39)
    );
    let (state, split) = taken_split(&runner, 25);
    assert_eq!(split, (25, 7, 18));
    assert_eq!(state.objects[&placed[0]].zone, Zone::Library);
}

/// CR 701.24a + CR 113.6b: Gaea's Blessing ("When this card is put into your graveyard from your
/// library, shuffle your graveyard into your library.") ends its segment as Emrakul does; Anger
/// ("As long as this card is in your graveyard and you control a Mountain, creatures you control
/// have haste.") functions in the graveyard it lands in, so its repetition is performed too.
#[test]
fn a_gaeas_blessing_or_an_anger_milled_by_liliana_is_performed() {
    let Some(db) = shared_card_db() else { return };
    for (card, split) in [("Gaea's Blessing", (15, 7, 8)), ("Anger", (15, 6, 9))] {
        let (mut runner, pair, placed) = board_l(db, &[], &[], &[(card, 16)]);
        assert!(drive_board_l(&mut runner, pair), "{card}: offered");
        let library = &runner.state().players[0].library;
        assert_eq!(library.index_of(&placed[0]), Some(16), "{card}");
        assert_eq!(taken_split(&runner, 15).1, split, "{card}");
    }
    // CR 603.2 + CR 120.3a: Glowing One's "Whenever a player mills a nonland card, you gain 1
    // life." fires once and closed on a Grizzly Bears milled in repetition 1, but a gain is not a
    // player loss, so it is not admitted and the walk ends there.
    let (mut runner, pair, _) = board_l(db, &["Glowing One"], &[], &[("Grizzly Bears", 0)]);
    assert!(drive_board_l(&mut runner, pair), "Glowing One: offered");
    assert_eq!(repetition_walks(&runner, 1)[0], (Some(1), 0));
}

/// CR 401.2 + CR 603.2c + CR 733.2a: Syr Konrad, the Grim ("Whenever another creature dies, or a
/// creature card is put into a graveyard from anywhere other than the battlefield, or a creature
/// card leaves your graveyard, Syr Konrad deals 1 damage to each opponent.") under P0 damages P1 2
/// a repetition, as offered, and 1 more for each creature card milled, which the holder's view
/// never shows. A Grizzly Bears at offer depth 0 is milled in repetition 1, so a take of 9 commits
/// none and performs repetition 1 until the Bears is public, Gravecrawler leaving P0's graveyard
/// having dealt P1 1 and Konrad's trigger for the Bears waiting at P0's priority; over all Swamps
/// it commits 9 and P1 dies.
#[test]
fn a_syr_konrad_liliana_take_stops_once_a_milled_creature_card_is_public() {
    let Some(db) = shared_card_db() else { return };
    let konrad = ["Syr Konrad, the Grim"];
    let (mut runner, pair, placed) = board_l(db, &konrad, &[], &bears(&[0, 5, 9]));
    assert!(
        drive_board_l(&mut runner, pair),
        "{:?}",
        latest_verdict(runner.state())
    );
    assert_eq!(
        (offered_parts(&runner).0, lives(runner.state())),
        (IterationCount::Fixed(9), vec![20, 18])
    );
    let library = &runner.state().players[0].library;
    let depths: Vec<Option<usize>> = placed.iter().map(|id| library.index_of(id)).collect();
    assert_eq!(depths, [Some(0), Some(5), Some(9)]);
    let (state, split) = taken_split(&runner, 9);
    assert_eq!(split, (0, 0, 0));
    assert_eq!(lives(&state), [20, 17]);
    assert_eq!(stack_sources(&state).last(), Some(&"Syr Konrad, the Grim"));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    let (mut runner, pair, _) = board_l(db, &konrad, &[], &[]);
    assert!(
        drive_board_l(&mut runner, pair),
        "reach: all Swamps is offered"
    );
    assert_eq!(offered_parts(&runner).0, IterationCount::Fixed(9));
    let (state, (delivered, ..)) = taken_split(&runner, 9);
    assert_eq!((delivered, state.players[1].life), (9, 0), "reach");
    assert!(state.game_end.is_some(), "reach: P1 dies in repetition 9");
}

/// A take of `count` from `runner`'s offer: the board after it and the repetitions it committed.
fn committed_take(runner: &GameRunner, count: u32) -> (GameState, u32) {
    let mut taken = GameRunner::from_state(runner.state().clone());
    let committed = last_repetition(&take(&mut taken, count));
    (taken.state().clone(), committed)
}

/// The last repetition `events` committed, 0 for none.
fn last_repetition(events: &[GameEvent]) -> u32 {
    (events.iter())
        .filter_map(|event| match event {
            GameEvent::ShortcutRepetition { repetition, .. } => Some(*repetition),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// The published per-repetition counter delta of `runner`'s offer.
fn published_counters(
    runner: &GameRunner,
) -> std::collections::BTreeMap<(CounterClass, ObjectClass), i64> {
    let (_, _, certificate) = offered_parts(runner);
    let per_cycle = certificate.per_cycle.expect("the offer carries its period");
    per_cycle.period.delta.counters
}

/// How many Lightning Bolts stand on top of P0's library.
fn bolts_on_top(state: &GameState) -> usize {
    (state.players[0].library.iter())
        .take_while(|id| state.objects[*id].name == "Lightning Bolt")
        .count()
}

/// Lightning Bolts at `board_l` offer depths `0..count`.
fn bolts(count: usize) -> Vec<(&'static str, usize)> {
    (0..count).map(|depth| ("Lightning Bolt", depth)).collect()
}

/// Grizzly Bears at `board_l` offer depths `depths`.
fn bears(depths: &[usize]) -> Vec<(&'static str, usize)> {
    depths
        .iter()
        .map(|&depth| ("Grizzly Bears", depth))
        .collect()
}

/// Removes every card below the top `keep` of P0's library from the game.
fn keep_library_top(runner: &mut GameRunner, keep: usize) {
    let state = runner.state_mut();
    let cut: Vec<ObjectId> = (state.players[0].library.iter())
        .skip(keep)
        .copied()
        .collect();
    for id in cut {
        remove_from_zone(state, id, Zone::Library, P0);
        state.objects.remove(&id);
    }
}

const CREATURE_PLUS_ONES: (CounterClass, ObjectClass) =
    (CounterClass::Plus1Plus1, ObjectClass::Creature);

/// CR 401.2 + CR 122.1a + CR 119.9: beside Syr Konrad, the Grim, Glowing One ("Whenever a player
/// mills a nonland card, you gain 1 life.") and Ajani's Pridemate ("Whenever you gain life, put a
/// +1/+1 counter on this creature.") under P0 grow by what the hidden cards Liliana mills are, so
/// the offered period states no counter growth. A take of 6 over Bolts gains P0 2 life and the
/// Pridemate 2 counters a repetition; over Swamps neither grows. P1 at 18 loses 2 a repetition.
#[test]
fn a_relieved_counter_writer_is_published_on_no_axis() {
    let Some(db) = shared_card_db() else { return };
    for (library, nonland) in [(bolts(24), 12), (vec![], 0)] {
        let (mut runner, pair, _) = board_l(
            db,
            &["Syr Konrad, the Grim", "Glowing One", "Ajani's Pridemate"],
            &[],
            &library,
        );
        assert!(
            drive_board_l(&mut runner, pair),
            "{nonland}: {:?}",
            latest_verdict(runner.state())
        );
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(count, IterationCount::Fixed(9), "{nonland}");
        let period = &certificate
            .per_cycle
            .as_ref()
            .expect("the offer carries its period")
            .period;
        assert_eq!(
            period.delta.counters.get(&CREATURE_PLUS_ONES),
            None,
            "{period:?}"
        );
        let (class, object) = CREATURE_PLUS_ONES;
        assert!(
            !certificate
                .unbounded
                .contains(&ResourceAxis::Counter(class, object)),
            "{:?}",
            certificate.unbounded
        );
        assert_eq!(
            period.delta.life,
            std::collections::BTreeMap::from([(P1, -2)]),
            "reach"
        );
        let pridemate = on_battlefield(runner.state(), "Ajani's Pridemate");
        assert!(
            !certificate.period_objects.sources.is_empty(),
            "reach: {nonland}"
        );
        assert!(
            (certificate.period_objects.changes.iter()).all(|change| change.object != pridemate),
            "{nonland}: {:?}",
            certificate.period_objects.changes
        );
        let before = runner.state();
        let (state, committed) = committed_take(&runner, 6);
        assert_eq!(committed, 6, "{nonland}");
        assert_eq!(
            state.players[1].life,
            before.players[1].life - 12,
            "{nonland}"
        );
        assert_eq!(
            state.players[0].life - before.players[0].life,
            nonland,
            "{nonland}"
        );
        assert_eq!(
            card_counters(&state, "Ajani's Pridemate", CounterType::Plus1Plus1)
                - card_counters(before, "Ajani's Pridemate", CounterType::Plus1Plus1),
            nonland as u32,
            "{nonland}"
        );
    }
}

/// CR 614.1a + CR 401.2: Hardened Scales ("If one or more +1/+1 counters would be put on a
/// creature you control, that many plus one +1/+1 counters are put on it instead.") or Doubling
/// Season ("If an effect would put one or more counters on a permanent you control, it puts twice
/// that many of those counters on that permanent instead.") makes each of the Pridemate's relieved
/// writes two counters, all of which the relief omits; a take of 3 over Bolts puts two on it for
/// each nonland card milled.
#[test]
fn a_replacement_on_a_relieved_write_is_relieved_with_it() {
    let Some(db) = shared_card_db() else { return };
    for amplifier in ["Hardened Scales", "Doubling Season"] {
        let (mut runner, pair, _) = board_l(
            db,
            &[
                "Syr Konrad, the Grim",
                "Glowing One",
                "Ajani's Pridemate",
                amplifier,
            ],
            &[],
            &bolts(24),
        );
        assert!(
            drive_board_l(&mut runner, pair),
            "{amplifier}: {:?}",
            latest_verdict(runner.state())
        );
        assert_eq!(
            published_counters(&runner).get(&CREATURE_PLUS_ONES),
            None,
            "{amplifier}"
        );
        let (state, committed) = committed_take(&runner, 3);
        assert_eq!(committed, 3, "{amplifier}");
        assert_eq!(
            card_counters(&state, "Ajani's Pridemate", CounterType::Plus1Plus1)
                - card_counters(runner.state(), "Ajani's Pridemate", CounterType::Plus1Plus1),
            12,
            "{amplifier}"
        );
    }
}

/// CR 603.2 + CR 401.2: Cathars' Crusade ("Whenever a creature you control enters, put a +1/+1
/// counter on each creature you control.") puts a counter on each of Walking Corpse, Liliana the
/// Repentant, Syr Konrad, the Grim and Slogurk, the Overslime each repetition, when Gravecrawler
/// enters; only Slogurk's land-caused counters are relieved, so the published creature growth is
/// 4 a repetition and the offer states Crusade's one counter on Slogurk. A take of 3 puts 3 on
/// Walking Corpse and 3 plus one per Swamp milled on Slogurk. Without Crusade no counter growth is
/// published.
#[test]
fn only_the_writes_the_departures_cause_are_relieved() {
    let Some(db) = shared_card_db() else { return };
    let konrad_slogurk = ["Syr Konrad, the Grim", "Slogurk, the Overslime"];
    let (mut runner, pair, _) = board_l(
        db,
        &[konrad_slogurk[0], konrad_slogurk[1], "Cathars' Crusade"],
        &[],
        &[],
    );
    assert!(
        drive_board_l(&mut runner, pair),
        "{:?}",
        latest_verdict(runner.state())
    );
    assert_eq!(
        published_counters(&runner).get(&CREATURE_PLUS_ONES),
        Some(&4)
    );
    let slogurk = on_battlefield(runner.state(), "Slogurk, the Overslime");
    let (_, _, certificate) = offered_parts(&runner);
    assert!(
        certificate
            .period_objects
            .changes
            .contains(&PeriodObjectChange {
                object: slogurk,
                change: ObjectChange::Counters {
                    counter_type: CounterType::Plus1Plus1,
                    amount: 1,
                },
            }),
        "{:?}",
        certificate.period_objects.changes
    );
    let (state, committed) = committed_take(&runner, 3);
    assert_eq!(committed, 3);
    let grown = |name: &str| {
        card_counters(&state, name, CounterType::Plus1Plus1)
            - card_counters(runner.state(), name, CounterType::Plus1Plus1)
    };
    assert_eq!(grown("Walking Corpse"), 3);
    assert_eq!(grown("Slogurk, the Overslime"), 3 + 6);

    let (mut runner, pair, _) = board_l(db, &konrad_slogurk, &[], &[]);
    assert!(drive_board_l(&mut runner, pair), "control: offered");
    assert_eq!(
        published_counters(&runner).get(&CREATURE_PLUS_ONES),
        None,
        "control"
    );
}

/// CR 401.2 + CR 733.2a: Vulturous Zombie and The Haunt of Hightower ("Whenever a card is put
/// into an opponent's graveyard from anywhere, put a +1/+1 counter on [it].") under P1 grow by one
/// when Gravecrawler ("You may cast this card from your graveyard as long as you control a
/// Zombie.") is sacrificed, which the offer states, and by one for each card Liliana the Repentant
/// ("Whenever another creature or planeswalker you control enters, mill two cards.") mills, which
/// it relieves. A take of 3 commits 3 and the writer grows 3 a repetition.
#[test]
fn a_relieved_writer_that_also_fires_on_a_stated_event_keeps_the_take() {
    let Some(db) = shared_card_db() else { return };
    for writer in ["Vulturous Zombie", "The Haunt of Hightower"] {
        let (mut runner, pair, _) = board_l(db, &[], &[writer], &[]);
        assert!(drive_board_l(&mut runner, pair), "{writer}: offered");
        assert_eq!(
            published_counters(&runner).get(&CREATURE_PLUS_ONES),
            Some(&1),
            "{writer}"
        );
        let (state, committed) = committed_take(&runner, 3);
        assert_eq!(committed, 3, "{writer}");
        assert_eq!(
            card_counters(&state, writer, CounterType::Plus1Plus1)
                - card_counters(runner.state(), writer, CounterType::Plus1Plus1),
            3 * (1 + 2),
            "{writer}"
        );
    }
}

/// CR 401.2 + CR 733.2a: Ajani's Pridemate ("Whenever you gain life, put a +1/+1 counter on this
/// creature.") grows once for Blood Artist's ("Whenever this creature or another creature dies,
/// target player loses 1 life and you gain 1 life.") gain when Gravecrawler dies, which the offer
/// states, and once for each Lightning Bolt milled by Glowing One's ("Whenever a player mills a
/// nonland card, you gain 1 life.") gain, which it relieves. Each take of 3 commits 3: with all
/// three, with no relief (no Glowing One), and with all relief (no Blood Artist).
#[test]
fn a_relieved_gain_writer_that_also_fires_on_a_stated_gain_keeps_the_take() {
    let Some(db) = shared_card_db() else { return };
    for (cards, published, grown) in [
        (
            &["Glowing One", "Ajani's Pridemate", "Blood Artist"][..],
            Some(&1),
            3 * (1 + 2),
        ),
        (&["Ajani's Pridemate", "Blood Artist"][..], Some(&1), 3),
        (&["Glowing One", "Ajani's Pridemate"][..], None, 3 * 2),
    ] {
        let (mut runner, pair, _) = board_l(db, cards, &[], &bolts(30));
        assert!(drive_board_l(&mut runner, pair), "{cards:?}: offered");
        assert_eq!(
            published_counters(&runner).get(&CREATURE_PLUS_ONES),
            published,
            "{cards:?}"
        );
        let (state, committed) = committed_take(&runner, 3);
        assert_eq!(committed, 3, "{cards:?}");
        assert_eq!(
            card_counters(&state, "Ajani's Pridemate", CounterType::Plus1Plus1)
                - card_counters(runner.state(), "Ajani's Pridemate", CounterType::Plus1Plus1),
            grown,
            "{cards:?}"
        );
    }
}

/// A reader of Slogurk's counters, and the card that reads them: name, seat and how it is added.
type CounterReader = (
    &'static str,
    PlayerId,
    fn(&mut GameScenario) -> Option<ObjectId>,
);

/// CR 401.2 + CR 611.3a + CR 613.4c: Slogurk, the Overslime ("Whenever a land card is put into your
/// graveyard from anywhere, put a +1/+1 counter on Slogurk.") under P0 grows by one for each Swamp
/// Liliana mills, two a repetition; a static, cost reducer or replacement that reads its counters
/// or power puts nothing on the stack and moves no published axis, so each is offered, the growth
/// published on no axis, and a take of 6 commits 6: Slogurk gains 12 (24 with Hardened Scales,
/// "that many plus one"), and Luxior, Giada's Gift ("Equipped creature gets +1/+1 for each counter
/// on it.") attached to it and Clamavus ("Each creature you control gets +1/+1 for each +1/+1
/// counter on it.") each add one power per counter. Over Bolts Slogurk does not grow.
#[test]
fn after_state_readers_of_an_own_counter_writer_are_offered_and_taken() {
    let Some(db) = shared_card_db() else { return };
    let readers: [CounterReader; 12] = [
        ("Luxior, Giada's Gift", P0, |scenario| {
            Some(
                scenario
                    .add_artifact_from_oracle(
                        P0,
                        "Luxior, Giada's Gift",
                        "Equipped creature gets +1/+1 for each counter on it.\nEquipped permanent \
                         isn't a planeswalker and is a creature in addition to its other types. \
                         (Loyalty abilities can still be activated.)\nEquip planeswalker \
                         {1}\nEquip {3}",
                    )
                    .with_subtypes(vec!["Equipment"])
                    .as_legendary()
                    .id(),
            )
        }),
        ("Clamavus", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Clamavus",
                3,
                3,
                "Proclamator Hailer — Each creature you control gets +1/+1 for each +1/+1 counter \
                 on it.",
            );
            None
        }),
        ("Hamza, Guardian of Arashin", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Hamza, Guardian of Arashin",
                5,
                5,
                "This spell costs {1} less to cast for each creature you control with a +1/+1 \
                 counter on it.\nCreature spells you cast cost {1} less to cast for each creature \
                 you control with a +1/+1 counter on it.",
            );
            None
        }),
        ("Bristlepack Sentry", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Bristlepack Sentry",
                3,
                3,
                "Defender\nAs long as you control a creature with power 4 or greater, this \
                 creature can attack as though it didn't have defender.",
            );
            None
        }),
        ("Champion's Drake", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Champion's Drake",
                1,
                1,
                "Flying\nThis creature gets +3/+3 as long as you control a creature with three or \
                 more level counters on it.",
            );
            None
        }),
        ("Crabapple Cohort", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Crabapple Cohort",
                4,
                4,
                "This creature gets +1/+1 as long as you control another green creature.",
            );
            None
        }),
        ("Formation Breaker", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Formation Breaker",
                2,
                1,
                "Creatures with power less than this creature's power can't block it.\nAs long \
                 as you control a creature with a counter on it, this creature gets +1/+2.",
            );
            None
        }),
        ("Foundry Hornet", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Foundry Hornet",
                2,
                3,
                "Flying\nWhen this creature enters, if you control a creature with a +1/+1 \
                 counter on it, creatures your opponents control get -1/-1 until end of turn.",
            );
            None
        }),
        ("Forgotten Creation", P1, |scenario| {
            scenario.add_creature_from_oracle(
                P1,
                "Forgotten Creation",
                3,
                3,
                "Skulk (This creature can't be blocked by creatures with greater power.)\nAt the \
                 beginning of your upkeep, you may discard all the cards in your hand. If you do, \
                 draw that many cards.",
            );
            None
        }),
        ("Tesak, Judith's Hellhound", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Tesak, Judith's Hellhound",
                3,
                3,
                "Unleash (You may have this creature enter with a +1/+1 counter on it. It can't \
                 block as long as it has a +1/+1 counter on it.)\nOther Dogs you control have \
                 unleash.\nCreatures you control with counters on them have haste.\nWhenever \
                 Tesak attacks, add {R} for each attacking creature.",
            );
            None
        }),
        ("Voice of the Blessed", P0, |scenario| {
            scenario.add_creature_from_oracle(
                P0,
                "Voice of the Blessed",
                2,
                2,
                "Whenever you gain life, put a +1/+1 counter on this creature.\nAs long as this \
                 creature has four or more +1/+1 counters on it, it has flying and vigilance.\nAs \
                 long as this creature has ten or more +1/+1 counters on it, it has indestructible.",
            );
            None
        }),
        ("Hardened Scales", P0, |_| None),
    ];
    for (reader, seat, add) in readers {
        for library in [vec![], bolts(16)] {
            let leg = format!("{reader} over {} Bolts", library.len());
            let real: &[&str] = match reader {
                "Hardened Scales" => &[reader],
                _ => &[],
            };
            let p0: Vec<&str> = std::iter::once("Slogurk, the Overslime")
                .chain(real.iter().copied())
                .collect();
            let (mut runner, pair, _, equipment) = board_l_with(db, &p0, &[], &library, add);
            let slogurk = (runner.state().battlefield.iter().copied())
                .find(|id| runner.state().objects[id].name == "Slogurk, the Overslime")
                .expect("Slogurk");
            if let Some(equipment) = equipment {
                attach_to(runner.state_mut(), equipment, slogurk);
            }
            assert!(
                drive_board_l(&mut runner, pair),
                "{leg}: {seat:?}: {:?}",
                latest_verdict(runner.state())
            );
            if !library.is_empty() {
                assert!(bolts_on_top(runner.state()) >= 12, "{leg}: reach");
            }
            assert_eq!(
                published_counters(&runner).get(&CREATURE_PLUS_ONES),
                None,
                "{leg}"
            );
            let (state, committed) = committed_take(&runner, 6);
            assert_eq!(committed, 6, "{leg}");
            let counters = |state: &GameState| {
                card_counters(state, "Slogurk, the Overslime", CounterType::Plus1Plus1) as i32
            };
            let per_swamp = if reader == "Hardened Scales" { 2 } else { 1 };
            let grown = if library.is_empty() {
                12 * per_swamp
            } else {
                0
            };
            assert_eq!(counters(&state) - counters(runner.state()), grown, "{leg}");
            if matches!(reader, "Luxior, Giada's Gift" | "Clamavus") {
                let power = state.objects[&slogurk].power(Reader::Outside);
                assert_eq!(power, Some(3 + 2 * counters(&state)), "{leg}");
            }
        }
    }
}

/// Lurking Green Dragon: "Flying / This creature can't attack unless defending player controls a
/// creature with flying."
const LURKING_GREEN_DRAGON: &str =
    "Flying\nThis creature can't attack unless defending player controls a creature with flying.";

/// CR 613.1f + CR 508.1c + CR 401.2: Abzan Falconer ("Each creature you control with a +1/+1 counter
/// on it has flying.") gives Slogurk, the Overslime ("Whenever a land card is put into your
/// graveyard from anywhere, put a +1/+1 counter on Slogurk.") flying once a land is milled;
/// Lurking Green Dragon under P1 reads it only at a declaration, outside the period, so the loop
/// is offered and taken. The two cards milled before the offer are Bolts, so at the offer Slogurk
/// has neither counter nor flying and the Dragon may not attack P0. A take of 6 over Swamps puts
/// 12 counters on Slogurk, after which the Dragon may attack; over Bolts it puts none and the
/// Dragon still may not.
#[test]
fn a_reader_of_what_a_counter_keyed_effect_grants_a_writer_is_offered_and_taken() {
    let Some(db) = shared_card_db() else { return };
    for (bolts_after, grown) in [(0, 12), (30, 0)] {
        let leg = format!("{bolts_after} Bolts after the first two");
        let (mut runner, pair, placed, dragon) = board_l_with(
            db,
            &["Slogurk, the Overslime", "Abzan Falconer"],
            &[],
            &bolts(2 + bolts_after),
            |scenario| {
                scenario
                    .add_creature_from_oracle(
                        P1,
                        "Lurking Green Dragon",
                        4,
                        4,
                        LURKING_GREEN_DRAGON,
                    )
                    .id()
            },
        );
        // Board L leaves two Swamps on top; under them, the setup repetition mills two Bolts.
        {
            let library = &mut runner.state_mut().players[0].library;
            for _ in 0..2 {
                let swamp = library.remove(0);
                library.push_back(swamp);
            }
            assert_eq!(library.index_of(&placed[0]), Some(0), "{leg}");
        }
        let slogurk_reading = |state: &GameState| {
            let slogurk = (state.battlefield.iter().map(|id| &state.objects[id]))
                .find(|object| object.name == "Slogurk, the Overslime")
                .expect("Slogurk");
            (
                slogurk
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                slogurk.has_keyword(&Keyword::Flying),
            )
        };
        let dragon_attacks = |state: &GameState| {
            let mut turn = state.clone();
            turn.active_player = P1;
            engine::game::combat::validate_attack_declaration(
                &turn,
                &[(dragon, AttackTarget::Player(P0))],
                &[],
            )
        };
        assert!(
            drive_board_l(&mut runner, pair),
            "{leg}: {:?}",
            latest_verdict(runner.state())
        );
        assert_eq!(slogurk_reading(runner.state()), (0, false), "{leg}");
        let refused = dragon_attacks(runner.state()).expect_err("no creature of P0's flies");
        assert!(refused.contains("can't attack"), "{leg}: {refused}");
        let (state, committed) = committed_take(&runner, 6);
        assert_eq!(committed, 6, "{leg}");
        assert_eq!(dragon_attacks(&state).is_ok(), grown > 0, "{leg}");
        assert_eq!(slogurk_reading(&state), (grown, grown > 0), "{leg}");
    }
}

/// CR 733.2a + CR 119.9 + CR 401.2: Sanguine Bond ("Whenever you gain life, target opponent loses
/// that much life.") beside Glowing One under P0 makes P1 lose 1 for each nonland card milled. The
/// holder's-view replay mills blank nonland cards, so the offer publishes P1 −2 a repetition, and
/// a take stops before the first repetition whose real gains are fewer: with Bolts at the first
/// four offer depths a take of 6 commits 2, P1 losing exactly 2 for each. Over all Bolts it commits
/// 6; over all Swamps the drain the offer would forecast is absent from the public history, so it
/// is never offered.
#[test]
fn a_life_reader_on_relieved_gains_holds_the_published_drain() {
    let Some(db) = shared_card_db() else { return };
    let cards = ["Glowing One", "Sanguine Bond"];
    for (library, committed) in [(bolts(6), 2), (bolts(24), 6)] {
        let (mut runner, pair, _) = board_l(db, &cards, &[], &library);
        assert!(
            drive_board_l(&mut runner, pair),
            "{:?}",
            latest_verdict(runner.state())
        );
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(
            (count, lives(runner.state())),
            (IterationCount::Fixed(9), vec![22, 18])
        );
        let per_cycle = certificate.per_cycle.as_ref().expect("its period");
        assert_eq!(
            per_cycle.period.delta.life,
            std::collections::BTreeMap::from([(P1, -2)])
        );
        assert!(certificate.unbounded.contains(&ResourceAxis::Life(P1)));
        if library.len() == 6 {
            assert_eq!(bolts_on_top(runner.state()), 4, "reach");
        }
        let (state, taken) = committed_take(&runner, 6);
        assert_eq!(taken, committed);
        assert_eq!(
            lives(&state),
            [22 + 2 * taken as i32, 18 - 2 * taken as i32]
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
    }
    let (mut runner, pair, _) = board_l(db, &cards, &[], &[]);
    assert!(!drive_board_l(&mut runner, pair), "all Swamps");
    assert_eq!(
        latest_verdict(runner.state()),
        Err(OfferRefusal::Cover(
            ObjectGrowthVerdict::ResourceRecurrence(None)
        ))
    );
}

/// CR 733.2a + CR 122.1 + CR 401.2: Simic Ascendancy ("Whenever one or more +1/+1 counters are put
/// on a creature you control, put that many growth counters on this enchantment.") beside Glowing
/// One and Ajani's Pridemate under P0 grows 2 a repetition in the holder's-view replay, which the
/// offer publishes, the Pridemate's growth relieved. A take stops before the first repetition whose
/// real growth is less: with Bolts at the first six offer depths a take of 6 commits 3, Simic and
/// the Pridemate each gaining 2 a repetition; over all Bolts it commits 6, over all Swamps 0. The
/// whole take's ∞ display marks Simic's growth and not the Pridemate's, which the hidden cards
/// decide.
#[test]
fn a_published_counter_delta_holds_for_every_committed_repetition() {
    let Some(db) = shared_card_db() else { return };
    let growth = CounterType::Generic("growth".to_string());
    for (library, committed) in [(bolts(6), 3), (bolts(24), 6), (vec![], 0)] {
        let (mut runner, pair, _) = board_l(
            db,
            &["Glowing One", "Ajani's Pridemate", "Simic Ascendancy"],
            &[],
            &library,
        );
        assert!(
            drive_board_l(&mut runner, pair),
            "{:?}",
            latest_verdict(runner.state())
        );
        assert_eq!(offered_parts(&runner).0, IterationCount::Fixed(1000));
        assert_eq!(
            published_counters(&runner),
            std::collections::BTreeMap::from([((CounterClass::Other, ObjectClass::Other), 2)])
        );
        if library.len() == 6 {
            assert_eq!(bolts_on_top(runner.state()), 6, "reach");
        }
        let (state, taken) = committed_take(&runner, 6);
        assert_eq!(taken, committed, "{}", library.len());
        if committed == 6 {
            let marked = (state.unbounded_counter_targets.get(&P0)).cloned();
            let marked = marked.unwrap_or_default();
            let simic = on_battlefield(&state, "Simic Ascendancy");
            let pridemate = on_battlefield(&state, "Ajani's Pridemate");
            assert!(marked.contains(&(simic, growth.clone())), "{marked:?}");
            assert!(
                !marked.contains(&(pridemate, CounterType::Plus1Plus1)),
                "{marked:?}"
            );
        }
        for (name, counter) in [
            ("Simic Ascendancy", &growth),
            ("Ajani's Pridemate", &CounterType::Plus1Plus1),
        ] {
            assert_eq!(
                card_counters(&state, name, counter.clone())
                    - card_counters(runner.state(), name, counter.clone()),
                2 * committed,
                "{name}"
            );
        }
    }
}

/// Karlov of the Ghost Council, a legendary creature absent from the card fixture.
const KARLOV_OF_THE_GHOST_COUNCIL: &str = "Whenever you gain life, put two +1/+1 counters on \
     Karlov.\n{W}{B}, Remove six +1/+1 counters from Karlov: Exile target creature.";

/// CR 603.2d + CR 401.2: Annie Joins Up ("If a triggered ability of a legendary creature you
/// control triggers, that ability triggers an additional time.") makes legendary Liliana the
/// Repentant mill two cards twice a repetition, and legendary Karlov of the Ghost Council ("Whenever
/// you gain life, put two +1/+1 counters on Karlov.") put four counters on itself for each gain
/// Glowing One ("Whenever a player mills a nonland card, you gain 1 life.") makes. Every one of
/// those counters is the hidden cards', so no creature counter growth is published, and a take of
/// 3 over Bolts gains P0 12 and puts 48 on Karlov. Without Annie Karlov gets two a gain, also
/// unpublished. Cathars' Crusade ("Whenever a creature you control enters, put a +1/+1 counter on
/// each creature you control.") puts one on each of four creatures when Gravecrawler enters, which
/// stays published.
#[test]
fn a_relieved_writer_that_triggers_additional_times_is_relieved_each_time() {
    let Some(db) = shared_card_db() else { return };
    for (cards, published, take) in [
        (&["Glowing One", "Annie Joins Up"][..], None, Some((12, 4))),
        (&["Glowing One"], None, Some((6, 2))),
        (
            &["Glowing One", "Annie Joins Up", "Cathars' Crusade"],
            Some(&4),
            None,
        ),
    ] {
        let (mut runner, pair, _, ()) = board_l_with(db, cards, &[], &bolts(44), |scenario| {
            scenario
                .add_creature_from_oracle(
                    P0,
                    "Karlov of the Ghost Council",
                    2,
                    2,
                    KARLOV_OF_THE_GHOST_COUNCIL,
                )
                .as_legendary();
        });
        assert!(
            drive_board_l(&mut runner, pair),
            "{cards:?}: {:?}",
            latest_verdict(runner.state())
        );
        assert_eq!(
            published_counters(&runner).get(&CREATURE_PLUS_ONES),
            published,
            "{cards:?}"
        );
        let Some((gains, per_gain)) = take else {
            continue;
        };
        let karlov = |state: &GameState| {
            card_counters(
                state,
                "Karlov of the Ghost Council",
                CounterType::Plus1Plus1,
            )
        };
        let (state, committed) = committed_take(&runner, 3);
        assert_eq!(committed, 3, "{cards:?}");
        assert_eq!(
            state.players[0].life - runner.state().players[0].life,
            gains,
            "{cards:?}"
        );
        assert_eq!(
            karlov(&state) - karlov(runner.state()),
            per_gain * gains as u32,
            "{cards:?}"
        );
    }
}

/// CR 603.2d + CR 119.9 + CR 401.2: Delney, Streetwise Lookout ("If a triggered ability of a
/// creature you control with power 2 or less triggers, that ability triggers an additional time.")
/// makes Liliana the Repentant (2/2) mill four cards a repetition and Glowing One (2/2) gain P0 1
/// life twice for each nonland card. Every gain is the hidden cards', so the board is offered as
/// the undoubled one is, `Fixed(1000)` publishing no life, at [24, 20] after two Bolts are milled
/// before the offer; a take of 3 mills twelve Bolts, 24 gains. Sanguine Bond ("Whenever you gain
/// life, target opponent loses that much life."), an enchantment Delney does not double, makes P1
/// lose 1 a gain, 8 a repetition, so P1 at 16 dies in the second: `Fixed(2)` publishing P1's −8,
/// and a take of 2 ends the game. Without Delney the boards are offered at [20, 20] and at
/// [22, 18] publishing P1's −2.
#[test]
fn a_doubled_mill_observer_is_offered_as_the_undoubled_one_is() {
    let Some(db) = shared_card_db() else { return };
    let delney = "Delney, Streetwise Lookout";
    for (cards, count, scope, offered_at, life, take, after) in [
        (
            &["Glowing One", delney][..],
            1000,
            SignatureScope::Unbounded,
            [24, 20],
            vec![],
            3,
            [48, 20],
        ),
        (
            &["Glowing One"],
            1000,
            SignatureScope::Unbounded,
            [20, 20],
            vec![],
            3,
            [26, 20],
        ),
        (
            &["Glowing One", delney, "Sanguine Bond"],
            2,
            SignatureScope::OneRepetition,
            [24, 16],
            vec![(P1, -8)],
            2,
            [40, 0],
        ),
        (
            &["Glowing One", "Sanguine Bond"],
            9,
            SignatureScope::EveryRepetition,
            [22, 18],
            vec![(P1, -2)],
            3,
            [28, 12],
        ),
    ] {
        let (mut runner, pair, _) = board_l(db, cards, &[], &bolts(30));
        assert!(
            drive_board_l(&mut runner, pair),
            "{cards:?}: {:?}",
            latest_verdict(runner.state())
        );
        let (offered, _, certificate) = offered_parts(&runner);
        let per_cycle = certificate.per_cycle.as_ref().expect("its period");
        assert_eq!(
            (
                offered,
                per_cycle.scope,
                lives(runner.state()),
                per_cycle.period.delta.life.clone()
            ),
            (
                IterationCount::Fixed(count),
                scope,
                offered_at.to_vec(),
                life.into_iter().collect()
            ),
            "{cards:?}"
        );
        let (state, committed) = committed_take(&runner, take);
        assert_eq!(
            (committed, lives(&state)),
            (take, after.to_vec()),
            "{cards:?}"
        );
        if after[1] == 0 {
            assert_eq!(
                state.waiting_for,
                WaitingFor::GameOver { winner: Some(P0) },
                "{cards:?}"
            );
        } else {
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
                "{cards:?}"
            );
        }
    }
}

/// CR 603.2d + CR 401.2: Annie Joins Up makes legendary Liliana the Repentant mill two cards twice
/// a repetition and legendary Slogurk, the Overslime ("Whenever a land card is put into your
/// graveyard from anywhere, put a +1/+1 counter on Slogurk.") put two counters on itself for each
/// Swamp, so a take of 3 over Swamps grows it 24; without Annie it grows 6. Every counter is the
/// hidden cards', so the take's ∞ display marks none on Slogurk either way.
#[test]
fn a_take_marks_no_counter_growth_the_hidden_cards_caused() {
    let Some(db) = shared_card_db() else { return };
    for (cards, grown) in [
        (&["Slogurk, the Overslime", "Annie Joins Up"][..], 24),
        (&["Slogurk, the Overslime"], 6),
    ] {
        let (mut runner, pair, _) = board_l(db, cards, &[], &[]);
        assert!(
            drive_board_l(&mut runner, pair),
            "{cards:?}: {:?}",
            latest_verdict(runner.state())
        );
        let slogurk = on_battlefield(runner.state(), "Slogurk, the Overslime");
        let counters = |state: &GameState| {
            card_counters(state, "Slogurk, the Overslime", CounterType::Plus1Plus1)
        };
        let (state, committed) = committed_take(&runner, 3);
        assert_eq!(committed, 3, "{cards:?}");
        assert_eq!(
            counters(&state) - counters(runner.state()),
            grown,
            "{cards:?}"
        );
        assert!(
            state
                .unbounded_resources
                .get(&P0)
                .is_some_and(|axes| !axes.is_empty()),
            "reach: {cards:?} the take is displayed"
        );
        assert!(
            !(state.unbounded_counter_targets.get(&P0))
                .is_some_and(|marked| marked.contains(&(slogurk, CounterType::Plus1Plus1))),
            "{cards:?}: {:?}",
            state.unbounded_counter_targets
        );
    }
}

/// CR 733.2a + CR 733.2c + CR 701.17b: the Simic Ascendancy board above with P0's library cut so
/// eight Bolts remain at the offer and nothing beneath them. Repetitions 1 to 4 each mill two Bolts
/// and grow Simic 2; repetitions 5 and 6 mill nothing from the empty library ("If instructed to do
/// so, they mill as many as possible.") and grow 0. Nothing certified the offer, so the statement
/// holds the two measured repetitions and the holder's-view replay of each the rest, which mills
/// the same empty library: a take of 6 commits 6, growing 8. With 24 Bolts it commits 6, growing 12.
#[test]
fn a_repetition_an_emptied_library_mills_nothing_in_is_held_to_its_replay() {
    let Some(db) = shared_card_db() else { return };
    let growth = CounterType::Generic("growth".to_string());
    for (library, keep, grown, p0) in [(bolts(8), Some(10), 8, 28), (bolts(24), None, 12, 32)] {
        let (mut runner, pair, _) = board_l(
            db,
            &["Glowing One", "Ajani's Pridemate", "Simic Ascendancy"],
            &[],
            &library,
        );
        if let Some(keep) = keep {
            keep_library_top(&mut runner, keep);
        }
        assert!(
            drive_board_l(&mut runner, pair),
            "{keep:?}: {:?}",
            latest_verdict(runner.state())
        );
        assert_eq!(offered_parts(&runner).0, IterationCount::Fixed(1000));
        assert_eq!(
            published_counters(&runner),
            std::collections::BTreeMap::from([((CounterClass::Other, ObjectClass::Other), 2)])
        );
        if keep.is_some() {
            let state = runner.state();
            assert_eq!(
                (bolts_on_top(state), state.players[0].library.len()),
                (8, 8),
                "reach"
            );
        }
        let (state, taken) = committed_take(&runner, 6);
        assert_eq!((taken, state.players[0].life), (6, p0), "{keep:?}");
        assert_eq!(
            card_counters(&state, "Simic Ascendancy", growth.clone())
                - card_counters(runner.state(), "Simic Ascendancy", growth.clone()),
            grown,
            "{keep:?}"
        );
    }
}

/// CR 733.2a + CR 733.2c + CR 800.4a + CR 701.17b: each repetition Syr Konrad, the Grim deals each
/// opponent 2, and Glowing One and Ajani's Pridemate grow Simic Ascendancy by one for each Bolt
/// Liliana mills. P0's library cut to its first six cards holds four Bolts at the offer, so
/// repetitions 1 and 2 grow 2 and the rest, milling nothing, 0; the statement holds the repetitions
/// the offer measured and the holder's-view replay the rest, so the take of 9 commits 9 on two seats
/// or three, P1 (and P2) reaching 0 in the ninth (CR 704.5a + CR 104.2a). With P1 at 6, P1 leaves in
/// repetition 2 (CR 800.4a) owning nothing the period uses, and P2 reaches 0 in the ninth: cut to
/// six cards Simic grows 4, to ten (eight Bolts) 8, over the whole library 18.
#[test]
fn a_take_holds_the_seats_that_remain_to_the_offered_repetition() {
    let Some(db) = shared_card_db() else { return };
    let growth = CounterType::Generic("growth".to_string());
    let p2 = PlayerId(2);
    for (leg, seats, p1_life, keep, offered_at, end, grown) in [
        ("A", 2, None, Some(6), vec![20, 18], vec![24, 0], 4),
        ("D", 3, None, Some(6), vec![20, 18, 18], vec![24, 0, 0], 4),
        ("B", 3, Some(6), Some(6), vec![20, 4, 18], vec![24, 0, 0], 4),
        (
            "C",
            3,
            Some(6),
            Some(10),
            vec![20, 4, 18],
            vec![28, 0, 0],
            8,
        ),
        ("E", 3, Some(6), None, vec![20, 4, 18], vec![38, 0, 0], 18),
    ] {
        let scenario = match seats {
            2 => GameScenario::new(),
            _ => GameScenario::new_n_player(3, 42),
        };
        let (mut runner, pair, _, ()) = board_l_in(
            scenario,
            db,
            &[
                "Syr Konrad, the Grim",
                "Glowing One",
                "Ajani's Pridemate",
                "Simic Ascendancy",
            ],
            &[],
            &bolts(24),
            |scenario| {
                if let Some(life) = p1_life {
                    scenario.with_life(P1, life);
                }
                if seats == 3 {
                    for _ in 0..10 {
                        scenario.add_real_card(p2, "Swamp", Zone::Library, db);
                    }
                }
            },
        );
        if let Some(keep) = keep {
            keep_library_top(&mut runner, keep);
        }
        assert!(
            drive_board_l(&mut runner, pair),
            "{leg}: {:?}",
            latest_verdict(runner.state())
        );
        let (count, _, certificate) = offered_parts(&runner);
        let scope = certificate.per_cycle.as_ref().map(|period| period.scope);
        assert_eq!(
            (count, scope, lives(runner.state())),
            (
                IterationCount::Fixed(9),
                Some(SignatureScope::EveryRepetition),
                offered_at
            ),
            "{leg}"
        );
        assert_eq!(
            published_counters(&runner),
            std::collections::BTreeMap::from([((CounterClass::Other, ObjectClass::Other), 2)]),
            "{leg}"
        );
        let (state, taken) = committed_take(&runner, 9);
        assert_eq!((taken, lives(&state)), (9, end), "{leg}");
        assert_eq!(
            card_counters(&state, "Simic Ascendancy", growth.clone())
                - card_counters(runner.state(), "Simic Ascendancy", growth.clone()),
            grown,
            "{leg}"
        );
        assert_eq!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(P0) },
            "{leg}"
        );
    }
}

/// CR 733.2a + CR 104.3a + CR 800.4a + CR 701.17b: the emptied-library board above on three seats;
/// P2 owns ten Swamps in its library and nothing the period uses. P2's concession while the offer
/// stands still changes the board the offer was made on, so the offer is withdrawn: the take
/// commits nothing and P0 stays at 20. P0 plays the loop once, milling two Lightning Bolts, P0 22
/// and Simic Ascendancy +2, six Bolts left. The loop is offered again: three repetitions mill the
/// six Bolts and three mill nothing, so a take of 6 leaves P0 28 and Simic +8, as the unconceded
/// take of 6 does.
#[test]
fn a_concession_by_a_seat_the_period_does_not_use_withdraws_the_offer() {
    let Some(db) = shared_card_db() else { return };
    let growth = |state: &GameState| {
        card_counters(
            state,
            "Simic Ascendancy",
            CounterType::Generic("growth".to_string()),
        )
    };
    let p2 = PlayerId(2);
    for concede in [true, false] {
        let leg = format!("concede={concede}");
        let (mut runner, pair, _, ()) = board_l_in(
            GameScenario::new_n_player(3, 42),
            db,
            &["Glowing One", "Ajani's Pridemate", "Simic Ascendancy"],
            &[],
            &bolts(8),
            |scenario| {
                for _ in 0..10 {
                    scenario.add_real_card(p2, "Swamp", Zone::Library, db);
                }
            },
        );
        keep_library_top(&mut runner, 10);
        assert!(
            drive_board_l(&mut runner, pair),
            "{leg}: {:?}",
            latest_verdict(runner.state())
        );
        assert_eq!(
            (offered_parts(&runner).0, lives(runner.state())),
            (IterationCount::Fixed(1000), vec![20, 20, 20]),
            "{leg}"
        );
        assert_eq!(
            published_counters(&runner),
            std::collections::BTreeMap::from([((CounterClass::Other, ObjectClass::Other), 2)]),
            "{leg}"
        );
        let offered_growth = growth(runner.state());
        let offer = if concede {
            let mut again = withdrawn_by_concession(&mut runner, p2, 6, &leg);
            assert_eq!(again.state().players[0].life, 20, "{leg}: withdrawn");
            assert!(
                redrive_board_l(&mut again, pair, None),
                "{leg}: offered again"
            );
            let (count, _, certificate) = offered_parts(&again);
            assert_eq!(
                (
                    count,
                    certificate.per_cycle.map(|period| period.scope),
                    lives(again.state()),
                    growth(again.state()) - offered_growth,
                    bolts_on_top(again.state())
                ),
                (
                    IterationCount::Fixed(1000),
                    Some(SignatureScope::Unbounded),
                    vec![22, 20, 20],
                    2,
                    6
                ),
                "{leg}: offered again"
            );
            again
        } else {
            runner
        };
        let (state, taken) = committed_take(&offer, 6);
        assert_eq!((taken, state.players[0].life), (6, 28), "{leg}");
        assert_eq!(growth(&state) - offered_growth, 8, "{leg}");
    }
}

/// CR 733.2a + CR 401.2 + CR 603.2c: Syr Konrad, the Grim ("Whenever another creature dies, or a
/// creature card is put into a graveyard from anywhere other than the battlefield, or a creature
/// card leaves your graveyard, Syr Konrad deals 1 damage to each opponent.") under P0 deals P1 2 a
/// repetition, as offered, and 1 more for each creature card Liliana mills, which the holder's-view
/// replay never shows. A Grizzly Bears at offer depth 4 is milled in repetition 3, so a take of 9
/// commits 2 and performs repetition 3 until the Bears is public: Gravecrawler leaving P0's
/// graveyard takes P1 from 14 to 13, and Konrad's trigger for the Bears waits at P0's priority. At
/// offer depth 16 it is milled in repetition 9 likewise, after 8 committed, P1 going 2 to 1. Over
/// all Swamps it commits 9 and P1 dies; with Bears at every depth it commits none and performs
/// repetition 1 to its first Bears.
#[test]
fn a_konrad_take_stops_before_a_hidden_creature_cards_damage() {
    let Some(db) = shared_card_db() else { return };
    let every_depth: Vec<usize> = (0..30).collect();
    for (depths, committed) in [(&[4][..], 2), (&[16], 8), (&[], 9), (&every_depth[..], 0)] {
        let leg = format!("{} Bears from depth {:?}", depths.len(), depths.first());
        let (mut runner, pair, placed) =
            board_l(db, &["Syr Konrad, the Grim"], &[], &bears(depths));
        assert!(drive_board_l(&mut runner, pair), "{leg}");
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(
            (count, lives(runner.state())),
            (IterationCount::Fixed(9), vec![20, 18]),
            "{leg}"
        );
        let per_cycle = certificate.per_cycle.as_ref().expect("its period");
        assert_eq!(per_cycle.scope, SignatureScope::EveryRepetition, "{leg}");
        assert_eq!(
            per_cycle.period.delta.life,
            std::collections::BTreeMap::from([(P1, -2)]),
            "{leg}"
        );
        for (id, &depth) in placed.iter().zip(depths) {
            assert_eq!(
                runner.state().players[0].library.index_of(id),
                Some(depth),
                "{leg}: reach"
            );
        }
        let (state, taken) = committed_take(&runner, 9);
        assert_eq!(taken, committed, "{leg}");
        if committed == 9 {
            assert_eq!(lives(&state), [20, 0], "{leg}");
            assert!(state.game_end.is_some(), "{leg}: P1 dies");
        } else {
            // CR 603.3: Konrad's trigger for the Bears waits on the stack at P0's priority.
            assert_eq!(lives(&state), [20, 17 - 2 * committed as i32], "{leg}");
            assert_eq!(
                stack_sources(&state).last(),
                Some(&"Syr Konrad, the Grim"),
                "{leg}"
            );
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
                "{leg}"
            );
            assert_eq!(state.objects[&placed[0]].zone, Zone::Graveyard, "{leg}");
        }
    }
}

/// CR 733.2a + CR 733.2c: on three seats, Syr Konrad, the Grim under P0 deals each opponent 2 a
/// repetition, as offered, so P1 at 6 is predicted to leave in repetition 3; the Grizzly Bears at
/// offer depth 4 is milled in that repetition, so it diverges and the take ends at P0's priority
/// once the Bears is public, Konrad's trigger for it on the stack.
#[test]
fn a_konrad_divergence_where_a_seat_is_predicted_to_leave_ends_the_take_before_it() {
    let Some(db) = shared_card_db() else { return };
    for (library, committed, end) in [
        (bears(&[4]), 2, [20, 1, 13]),
        (vec![], 9, [20, 0, 0]),
        (bears(&[0]), 0, [20, 5, 17]),
    ] {
        let leg = format!("{library:?}");
        let (mut runner, pair, placed, _) = board_l_in(
            GameScenario::new_n_player(3, 42),
            db,
            &["Syr Konrad, the Grim"],
            &[],
            &library,
            |scenario| {
                scenario.with_life(P1, 8);
                for _ in 0..10 {
                    scenario.add_real_card(PlayerId(2), "Swamp", Zone::Library, db);
                }
            },
        );
        assert!(drive_board_l(&mut runner, pair), "{leg}");
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(
            (count, lives(runner.state())),
            (IterationCount::Fixed(9), vec![20, 6, 18]),
            "{leg}"
        );
        assert_eq!(
            certificate.per_cycle.expect("its period").period.delta.life,
            std::collections::BTreeMap::from([(P1, -2), (PlayerId(2), -2)]),
            "{leg}"
        );
        if let Some(&(_, depth)) = library.first() {
            assert_eq!(
                runner.state().players[0].library.index_of(&placed[0]),
                Some(depth),
                "{leg}: reach"
            );
        }
        let (state, taken) = committed_take(&runner, 9);
        assert_eq!((taken, lives(&state)), (committed, end.to_vec()), "{leg}");
        if committed == 9 {
            assert!(
                matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) }),
                "{leg}"
            );
        } else {
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
                "{leg}"
            );
            assert_eq!(
                stack_sources(&state).last(),
                Some(&"Syr Konrad, the Grim"),
                "{leg}"
            );
        }
    }
}

/// CR 733.2a + CR 401.2: Syr Konrad, the Grim ("Whenever another creature dies, or a creature card
/// is put into a graveyard from anywhere other than the battlefield, or a creature card leaves your
/// graveyard, Syr Konrad deals 1 damage to each opponent.") under P1 deals P0 1 when Gravecrawler
/// dies and 1 for each creature card Liliana mills, which the counted offer charges at up to 2 a
/// repetition. The Grizzly Bears milled in repetition 3 costs P0 1 within that charge, so a take of
/// 6 commits 6 and P0 goes 19 to 12; over all Swamps to 13, where the same proposal with its
/// charge lowered to 1 commits no whole repetition, the first repetition's −1 being outside its
/// stated −3..−2, and performs the first until its two milled Swamps are public. With Konrad under
/// P0 too, the Bears' damage to P1 is outside the charge, which bounds the proposer's life only,
/// so the counted take commits 2 and performs repetition 3 until the Bears is public.
#[test]
fn an_opposing_konrads_hidden_damage_is_within_a_counted_takes_charge() {
    let Some(db) = shared_card_db() else { return };
    let konrad = &["Syr Konrad, the Grim"][..];
    for (p0, offered_at, library, committed, end) in [
        (&[][..], [19, 20], bears(&[4]), 6, [12, 20]),
        (&[][..], [19, 20], vec![], 6, [13, 20]),
        (konrad, [19, 18], bears(&[4]), 2, [17, 13]),
        (konrad, [19, 18], vec![], 6, [13, 6]),
    ] {
        let leg = format!("{p0:?} {library:?}");
        let (mut runner, pair, placed) = board_l(db, p0, konrad, &library);
        assert!(
            drive_board_l(&mut runner, pair),
            "{leg}: {:?}",
            latest_verdict(runner.state())
        );
        let (count, _, certificate) = offered_parts(&runner);
        let scope = certificate.per_cycle.as_ref().map(|period| period.scope);
        assert_eq!(
            (count, scope, lives(runner.state())),
            (
                IterationCount::Fixed(6),
                Some(SignatureScope::OneRepetition),
                offered_at.to_vec()
            ),
            "{leg}"
        );
        if let Some(bear) = placed.first() {
            assert_eq!(
                runner.state().players[0].library.index_of(bear),
                Some(4),
                "{leg}: reach"
            );
        }
        let (state, taken) = committed_take(&runner, 6);
        assert_eq!((taken, lives(&state)), (committed, end.to_vec()), "{leg}");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{leg}"
        );
        if committed == 6 {
            assert!(
                placed
                    .iter()
                    .all(|bear| state.objects[bear].zone == Zone::Graveyard),
                "{leg}: the Bears milled"
            );
        }
        if p0.is_empty() && library.is_empty() {
            let mut lowered = GameRunner::from_state(runner.state().clone());
            act_events(
                &mut lowered,
                GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(6),
                    template: None,
                },
            );
            let WaitingFor::RespondToShortcut { proposal, .. } =
                &mut lowered.state_mut().waiting_for
            else {
                panic!("{leg}: no response window");
            };
            let period = &mut proposal.per_cycle.as_mut().expect("stated").period;
            assert_eq!(
                (period.delta.life.get(&P0), period.hidden_charge),
                (Some(&-3), 2),
                "{leg}: Gravecrawler's death and two hidden mills"
            );
            period.hidden_charge = 1;
            let library = |runner: &GameRunner| runner.state().players[0].library.len();
            let before = library(&lowered);
            let taken = last_repetition(&accept(&mut lowered));
            assert_eq!(
                (taken, lives(lowered.state()), before - library(&lowered)),
                (0, offered_at.to_vec(), 2),
                "{leg}: lowered charge"
            );
        }
    }
}

/// `seat` concedes while the offer stands (CR 104.3a), which leaves it open.
fn concede_at_offer(runner: &mut GameRunner, seat: PlayerId) {
    engine::game::engine::apply(
        runner.state_mut(),
        seat,
        GameAction::Concede { player_id: seat },
    )
    .expect("the seat concedes");
    assert!(is_offer(runner.state()), "the offer stays open");
}

/// `seat` concedes while the offer stands (CR 104.3a), so the offer is withdrawn (CR 733.2a): P0's
/// take of `count` commits nothing and P0 gets priority. The board after the refusal.
fn withdrawn_by_concession(
    runner: &mut GameRunner,
    seat: PlayerId,
    count: u32,
    leg: &str,
) -> GameRunner {
    concede_at_offer(runner, seat);
    let (state, committed) = committed_take(runner, count);
    assert_eq!(
        (committed, &state.waiting_for),
        (0, &WaitingFor::Priority { player: P0 }),
        "{leg}: withdrawn"
    );
    GameRunner::from_state(state)
}

/// Plays board L's loop from P0's priority, casting Gravecrawler from the graveyard or sacrificing
/// it by where it is, resolving `first`'s trigger first whenever its controller orders triggers;
/// whether an offer stands.
fn redrive_board_l(
    runner: &mut GameRunner,
    (altar, gravecrawler): (ObjectId, ObjectId),
    first: Option<&str>,
) -> bool {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for _ in 0..16 {
        if !matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ) {
            return false;
        }
        match runner.state().objects[&gravecrawler].zone {
            Zone::Stack => {}
            Zone::Graveyard => cast(runner, gravecrawler, vec![], CastPaymentMode::Auto),
            _ => {
                let index = ability(runner.state(), altar, true);
                activate(runner, altar, index);
            }
        }
        match first {
            None => settle(runner, &score),
            Some(first) => settle_ordering(runner, first, &score),
        }
        if is_offer(runner.state()) {
            return true;
        }
    }
    false
}

/// Cycles board L's period like `drive_board_l`, resolving `first`'s trigger first whenever its
/// controller orders triggers; whether an offer stands.
fn drive_board_l_ordering(
    runner: &mut GameRunner,
    (altar, gravecrawler): (ObjectId, ObjectId),
    first: &str,
) -> bool {
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    for _ in 0..8 {
        for activates in [false, true] {
            if !matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ) {
                return false;
            }
            if activates {
                let index = ability(runner.state(), altar, true);
                activate(runner, altar, index);
            } else {
                cast(runner, gravecrawler, vec![], CastPaymentMode::Auto);
            }
            settle_ordering(runner, first, &score);
            if is_offer(runner.state()) {
                return true;
            }
        }
    }
    false
}

/// Passes and answers by `score` until the stack is empty, an offer stands or the game ends,
/// resolving `first`'s trigger first whenever its controller orders triggers.
fn settle_ordering(runner: &mut GameRunner, first: &str, score: &dyn Fn(&GameAction) -> i32) {
    for _ in 0..400 {
        match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } | WaitingFor::GameOver { .. } => break,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let (mut order, mut rest): (Vec<usize>, Vec<usize>) =
                    (0..triggers.len()).partition(|&i| triggers[i].source_name == first);
                order.append(&mut rest);
                act(runner, GameAction::OrderTriggers { order });
            }
            _ => answer(runner, score),
        }
    }
}

fn energies(state: &GameState) -> Vec<u32> {
    state.players.iter().map(|player| player.energy).collect()
}

/// CR 733.2a + CR 733.2c + CR 104.3a + CR 800.4a + CR 104.2a: three seats, P0's Gravecrawler dying
/// beside Zulaport Cutthroat ("Whenever this creature or another creature you control dies, each
/// opponent loses 1 life and you gain 1 life.") and Aetherworks Marvel ("Whenever a permanent you
/// control is put into a graveyard, you get {E} (an energy counter)."), while P2's Solemnity
/// ("Players can't get counters.") keeps the energy out of the statement. P2's concession while
/// the offer stands takes Solemnity out of the game, so the board the offer describes is gone and
/// the offer is withdrawn: nothing is committed and no {E} is given. P0 plays the loop once on the
/// board left: Zulaport takes P1 to 1 (at 3) or 8 (at 10), P0 to 22, and Marvel, no longer stopped,
/// gives P0 {E}. The loop is offered again: at 3, one repetition, in which Zulaport's trigger ends
/// the game before Marvel's resolves: [23, 0, 2], energy 1. At 10, eight repetitions, each but the
/// last giving {E}: [30, 0, 9], energy 8. Unconceded, P1 and P2 at 3 leave in repetition 2, at 10
/// in 9.
#[test]
fn a_concession_that_lifts_a_counter_prohibition_withdraws_the_offer_and_it_is_offered_again() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let mill = |db: &CardDatabase| {
        let (runner, pair, _, ()) = board_l_in(
            GameScenario::new_n_player(3, 42),
            db,
            &["Zulaport Cutthroat", "Aetherworks Marvel"],
            &[],
            &[],
            |scenario| {
                scenario.with_life(P1, 3);
                scenario.with_life(p2, 3);
                scenario.add_real_card(p2, "Solemnity", Zone::Battlefield, db);
            },
        );
        (runner, pair)
    };
    let no_mill = |life: i32| {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
        let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
        for card in ["Swamp", "Zulaport Cutthroat", "Aetherworks Marvel"] {
            scenario.add_real_card(P0, card, Zone::Battlefield, db);
        }
        scenario.add_real_card(p2, "Solemnity", Zone::Battlefield, db);
        for seat in [P0, P1, p2] {
            for _ in 0..10 {
                scenario.add_real_card(seat, "Swamp", Zone::Library, db);
            }
        }
        scenario.with_life(P1, life);
        scenario.with_life(p2, life);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        (runner, (altar, gravecrawler))
    };
    let one = (
        1,
        SignatureScope::OneRepetition,
        [22, 1, 2],
        0,
        [23, 0, 2],
        1,
    );
    // (offered again: count, scope, at, stated {E} for P0, delivered to, P0's energy after)
    for (leg, (mut runner, pair), count, scope, offered_at, delivered_to, again) in [
        (
            "mill",
            mill(db),
            2,
            SignatureScope::OneRepetition,
            [21, 2, 2],
            [23, 0, 0],
            one,
        ),
        (
            "no mill, 3",
            no_mill(3),
            2,
            SignatureScope::OneRepetition,
            [21, 2, 2],
            [23, 0, 0],
            one,
        ),
        (
            "no mill, 10",
            no_mill(10),
            9,
            SignatureScope::EveryRepetition,
            [21, 9, 9],
            [30, 0, 0],
            (
                8,
                SignatureScope::EveryRepetition,
                [22, 8, 9],
                1,
                [30, 0, 9],
                8,
            ),
        ),
    ] {
        assert!(
            drive_board_l_ordering(&mut runner, pair, "Aetherworks Marvel"),
            "{leg}: {:?}",
            latest_verdict(runner.state())
        );
        let (offered, _, certificate) = offered_parts(&runner);
        let period = certificate.per_cycle.as_ref().expect("the offer's period");
        assert_eq!(
            (offered, period.scope, lives(runner.state())),
            (IterationCount::Fixed(count), scope, offered_at.to_vec()),
            "{leg}"
        );
        assert!(
            period.period.delta.energy.is_empty(),
            "{leg}: no energy stated"
        );
        let (state, committed) = committed_take(&runner, count);
        assert_eq!(
            (committed, lives(&state), energies(&state)),
            (count, delivered_to.to_vec(), vec![0, 0, 0]),
            "{leg}: unconceded"
        );
        assert_eq!(
            state.waiting_for,
            WaitingFor::GameOver { winner: Some(P0) },
            "{leg}"
        );
        let mut runner = withdrawn_by_concession(&mut runner, p2, count, leg);
        assert_eq!(
            (lives(runner.state()), energies(runner.state())),
            (offered_at.to_vec(), vec![0, 0, 0]),
            "{leg}: withdrawn"
        );
        let (count, scope, at, stated, delivered_to, energy) = again;
        assert!(
            redrive_board_l(&mut runner, pair, Some("Aetherworks Marvel")),
            "{leg}: offered again"
        );
        let (offered, _, certificate) = offered_parts(&runner);
        let period = certificate.per_cycle.as_ref().expect("the offer's period");
        assert_eq!(
            (
                offered,
                period.scope,
                lives(runner.state()),
                energies(runner.state()),
                period.period.delta.energy.get(&P0).copied().unwrap_or(0)
            ),
            (
                IterationCount::Fixed(count),
                scope,
                at.to_vec(),
                vec![1, 0, 0],
                stated
            ),
            "{leg}: offered again"
        );
        let (state, committed) = committed_take(&runner, count);
        assert_eq!(
            (committed, lives(&state), energies(&state), winner(&state)),
            (count, delivered_to.to_vec(), vec![energy, 0, 0], Some(P0)),
            "{leg}: the take of the offer made again"
        );
    }
}

/// Board L on three seats with P0's Syr Konrad, the Grim ("Whenever another creature dies, or a
/// creature card is put into a graveyard from anywhere other than the battlefield, or a creature
/// card leaves your graveyard, Syr Konrad deals 1 damage to each opponent."), `p0` beside it, P1
/// at `p1_life`, ten Swamps in P2's library and `library` in P0's; `lay` places the leg's
/// permanent, whose control passes to `controller` with no effect giving it, then the board is
/// driven to its offer.
fn konrad_three_seat_offer(
    db: &CardDatabase,
    p0: &[&str],
    (p1_life, library): (i32, &[(&str, usize)]),
    lay: impl FnOnce(&mut GameScenario) -> Option<ObjectId>,
    controller: Option<PlayerId>,
) -> (GameRunner, (ObjectId, ObjectId), Option<ObjectId>) {
    let mut cards = vec!["Syr Konrad, the Grim"];
    cards.extend_from_slice(p0);
    let (mut runner, pair, _, laid) = board_l_in(
        GameScenario::new_n_player(3, 42),
        db,
        &cards,
        &[],
        library,
        |scenario| {
            scenario.with_life(P1, p1_life);
            for _ in 0..10 {
                scenario.add_real_card(PlayerId(2), "Swamp", Zone::Library, db);
            }
            lay(scenario)
        },
    );
    if let Some(seat) = controller {
        let object = (runner.state_mut().objects)
            .get_mut(&laid.expect("a laid permanent"))
            .expect("on the battlefield");
        object.base_controller = Some(seat);
        object.controller = seat;
    }
    if !library.is_empty() {
        keep_library_top(&mut runner, 10);
    }
    assert!(
        drive_board_l(&mut runner, pair),
        "{:?}",
        latest_verdict(runner.state())
    );
    (runner, pair, laid)
}

/// Verbatim Oracle text (Stonecoil Serpent).
const STONECOIL_SERPENT: &str =
    "Reach, trample, protection from multicolored\nThis creature enters with X +1/+1 counters on it.";

/// CR 733.2a + CR 104.3a + CR 800.4a + CR 104.2a: board L on three seats, Syr Konrad dealing P1 and
/// P2 2 a repetition, offered 9 at [20, 6, 18]. Lumberknot reads "Hexproof (This creature can't be
/// the target of spells or abilities your opponents control.) Whenever a creature dies, put a +1/+1
/// counter on this creature." P2's concession while the offer stands removes P2 and what it owns,
/// and exiles what it controls: (i) P2's Lumberknot, (ii) P2's Solemnity ("Players can't get
/// counters. Counters can't be put on artifacts, creatures, enchantments, or lands."), (iii) the
/// Lumberknots P2 controls; on the plain leg nothing more. On every leg the board the offer
/// describes is gone, so the offer is withdrawn: nothing is committed. P0 plays the loop once on
/// the board left: P1 6 to 4, and on (ii) P0's Lumberknot, no longer under Solemnity, gets +1. The
/// loop is offered again stating P1 -2 a repetition (and on (ii) the counter): P1 4 to 0 in 2, P0
/// wins, [20, 0, 18]. Unconceded, each leg delivers 9 and P0 wins, as do the legs where P1's
/// Stonecoil Serpent, Lumberknot or Spike Feeder stands apart from every motion of the loop, and
/// C, where repetitions 1 to 4 mill Lightning Bolts for Glowing One's life and 5 to 9 mill nothing.
#[test]
fn a_concession_while_the_offer_stands_withdraws_it_and_the_loop_is_offered_again() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let real = |owner: PlayerId, name: &'static str| {
        move |scenario: &mut GameScenario| {
            Some(scenario.add_real_card(owner, name, Zone::Battlefield, db))
        }
    };
    let solemnity = |scenario: &mut GameScenario| {
        scenario.add_real_card(p2, "Solemnity", Zone::Battlefield, db);
        None
    };
    let serpent = |scenario: &mut GameScenario| {
        let id = scenario
            .add_creature_from_oracle(P1, "Stonecoil Serpent", 0, 0, STONECOIL_SERPENT)
            .as_artifact_creature()
            .id();
        scenario.with_counter(id, CounterType::Plus1Plus1, 1);
        Some(id)
    };
    let feeder = |owner: PlayerId| {
        move |scenario: &mut GameScenario| {
            let id = scenario.add_real_card(owner, "Spike Feeder", Zone::Battlefield, db);
            scenario.with_counter(id, CounterType::Plus1Plus1, 2);
            Some(id)
        }
    };
    let none = |_: &mut GameScenario| None;
    type Lay<'a> = Box<dyn FnOnce(&mut GameScenario) -> Option<ObjectId> + 'a>;
    let swamps = (8, &[][..]);
    let simic = bolts(24);
    let simic = (6, &simic[..]);
    let plus_one =
        std::collections::BTreeMap::from([((CounterClass::Plus1Plus1, ObjectClass::Creature), 1)]);
    let no_counter = std::collections::BTreeMap::new();
    // (leg, P0's extra cards, board, lay, controller, the counter the offer made again states,
    // unconceded take, exiled)
    let legs: Vec<(&str, &[&str], _, Lay, _, _, _, bool)> = vec![
        (
            "(i) P2's",
            &[],
            swamps,
            Box::new(real(p2, "Lumberknot")),
            None,
            Some(&no_counter),
            (9, [20, 0, 0]),
            false,
        ),
        (
            "(ii) P0's beside P2's Solemnity",
            &["Lumberknot"],
            swamps,
            Box::new(solemnity),
            None,
            Some(&plus_one),
            (9, [20, 0, 0]),
            false,
        ),
        (
            "(iii) P0's under P2",
            &[],
            swamps,
            Box::new(real(P0, "Lumberknot")),
            Some(p2),
            Some(&no_counter),
            (9, [20, 0, 0]),
            true,
        ),
        (
            "(iii) P1's under P2",
            &[],
            swamps,
            Box::new(real(P1, "Lumberknot")),
            Some(p2),
            Some(&no_counter),
            (9, [20, 0, 0]),
            true,
        ),
        (
            "plain",
            &[],
            swamps,
            Box::new(none),
            None,
            Some(&no_counter),
            (9, [20, 0, 0]),
            false,
        ),
        (
            "S: P1's Serpent",
            &[],
            swamps,
            Box::new(serpent),
            None,
            None,
            (9, [20, 0, 0]),
            false,
        ),
        (
            "S: P1's Lumberknot",
            &[],
            swamps,
            Box::new(real(P1, "Lumberknot")),
            None,
            None,
            (9, [20, 0, 0]),
            false,
        ),
        (
            "S: P1's Feeder",
            &[],
            swamps,
            Box::new(feeder(P1)),
            None,
            None,
            (9, [20, 0, 0]),
            true,
        ),
        (
            "S: P2's Feeder under P1",
            &[],
            swamps,
            Box::new(feeder(p2)),
            Some(P1),
            None,
            (9, [20, 0, 0]),
            true,
        ),
        (
            "C: P1's Lumberknot",
            &["Glowing One", "Ajani's Pridemate", "Simic Ascendancy"],
            simic,
            Box::new(real(P1, "Lumberknot")),
            None,
            None,
            (9, [28, 0, 0]),
            false,
        ),
    ];
    for (leg, p0, board, lay, controller, stated_again, unconceded, exiled) in legs {
        let (mut runner, pair, laid) = konrad_three_seat_offer(db, p0, board, lay, controller);
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(
            (
                count,
                certificate.per_cycle.as_ref().map(|period| period.scope)
            ),
            (
                IterationCount::Fixed(9),
                Some(SignatureScope::EveryRepetition)
            ),
            "{leg}: reach"
        );
        let (state, committed) = committed_take(&runner, 9);
        assert_eq!(
            (committed, lives(&state), winner(&state)),
            (unconceded.0, unconceded.1.to_vec(), Some(P0)),
            "{leg}: unconceded"
        );
        if exiled {
            assert_eq!(
                state.objects[&laid.expect("laid")].zone,
                Zone::Exile,
                "{leg}"
            );
        }
        let Some(stated_again) = stated_again else {
            continue;
        };
        assert_eq!(lives(runner.state()), [20, 6, 18], "{leg}: reach");
        let mut runner = withdrawn_by_concession(&mut runner, p2, 9, leg);
        assert_eq!(lives(runner.state()), [20, 6, 18], "{leg}: withdrawn");
        assert!(
            redrive_board_l(&mut runner, pair, None),
            "{leg}: offered again"
        );
        let (count, _, certificate) = offered_parts(&runner);
        let period = certificate.per_cycle.expect("its period");
        assert_eq!(
            (
                count,
                period.scope,
                lives(runner.state()),
                period.period.delta.life,
                &period.period.delta.counters
            ),
            (
                IterationCount::Fixed(2),
                SignatureScope::OneRepetition,
                vec![20, 4, 18],
                std::collections::BTreeMap::from([(P1, -2)]),
                stated_again
            ),
            "{leg}: offered again"
        );
        let (state, committed) = committed_take(&runner, 2);
        assert_eq!(
            (committed, lives(&state), winner(&state)),
            (2, vec![20, 0, 18], Some(P0)),
            "{leg}: the take of the offer made again"
        );
    }
}

/// CR 733.2a + CR 104.3a + CR 800.4a + CR 110.2a + CR 613.7 + CR 104.2a: board L on three seats,
/// Syr Konrad, the Grim ("Whenever another creature dies, or a creature card is put into a
/// graveyard from anywhere other than the battlefield, or a creature card leaves your graveyard,
/// Syr Konrad deals 1 damage to each opponent.") dealing P1 and P2 2 a repetition, offered 9.
/// P0's Lumberknot ("Hexproof (This creature can't be the target of spells or abilities your
/// opponents control.) Whenever a creature dies, put a +1/+1 counter on this creature.") is under
/// P2 as Reanimate ("Put target creature card from a graveyard onto the battlefield under your
/// control.") leaves it. r1: P1's Control Magic ("You control enchanted creature."), cast past its
/// hexproof with Glaring Spotlight ("Creatures your opponents control with hexproof can be the
/// targets of spells and abilities you control as though they didn't have hexproof."), controls
/// it; P2's concession leaves it under P1 with its counters. A: P2's Mind Control ("You control
/// enchanted creature."), cast past its hexproof with P2's own Glaring Spotlight, the later
/// timestamp, applies after P1's Control Magic; P2's concession takes Mind Control out of the game,
/// and the Lumberknot stays under P1. B: P1 cast P2's Control Magic, past its hexproof with Glaring
/// Spotlight, through Gonti, Lord of Luxury ("You may cast that card for as long as it remains
/// exiled"); P2's concession takes that Control Magic out of the game, the Lumberknot is then still
/// controlled by P2, and it is exiled. On every leg the concession changed
/// the board the offer describes, so the offer is withdrawn: nothing is committed. P0 plays the
/// loop once. On r1 and A, Gravecrawler's death triggers Konrad and P1's Lumberknot; P1's trigger
/// is put on the stack after P0's and resolves first, so the loop is offered again at P1 5 with
/// Konrad's trigger on the stack, stating P1 -2 and +1 on the Lumberknot: a take of 3, [20, 0, 18],
/// P0 wins. On B no Lumberknot triggers and the offer comes at P1 4: a take of 2, [20, 0, 18].
/// Unconceded, every leg delivers 9, P1 and P2 at 0, P0 wins.
#[test]
fn a_concession_withdraws_the_offer_wherever_it_leaves_the_bearer() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let plus_one =
        std::collections::BTreeMap::from([((CounterClass::Plus1Plus1, ObjectClass::Creature), 1)]);
    // (leg, the Lumberknot after the concession, offered again: count, scope, P1's life, counters)
    for (leg, left, again) in [
        (
            "r1",
            (Zone::Battlefield, Some(P1)),
            (3, SignatureScope::EveryRepetition, 5, plus_one.clone()),
        ),
        (
            "A",
            (Zone::Battlefield, Some(P1)),
            (3, SignatureScope::EveryRepetition, 5, plus_one.clone()),
        ),
        (
            "B",
            (Zone::Exile, None),
            (
                2,
                SignatureScope::OneRepetition,
                4,
                std::collections::BTreeMap::new(),
            ),
        ),
    ] {
        let (mut runner, pair, _, lumberknot) = board_l_in(
            GameScenario::new_n_player(3, 42),
            db,
            &["Syr Konrad, the Grim"],
            &[],
            &[],
            |scenario| {
                scenario.with_life(P1, 8);
                for _ in 0..10 {
                    scenario.add_real_card(p2, "Swamp", Zone::Library, db);
                }
                scenario.add_real_card(P0, "Lumberknot", Zone::Battlefield, db)
            },
        );
        {
            let object = runner.state_mut().objects.get_mut(&lumberknot).unwrap();
            object.base_controller = Some(p2);
            object.controller = p2;
        }
        place(runner.state_mut(), P1, "Glaring Spotlight", db);
        match leg {
            "r1" => {
                let aura = place(runner.state_mut(), P1, "Control Magic", db);
                attach_to(runner.state_mut(), aura, lumberknot);
            }
            "A" => {
                place(runner.state_mut(), p2, "Glaring Spotlight", db);
                let magic = place(runner.state_mut(), P1, "Control Magic", db);
                attach_to(runner.state_mut(), magic, lumberknot);
                let mind = place(runner.state_mut(), p2, "Mind Control", db);
                attach_to(runner.state_mut(), mind, lumberknot);
            }
            _ => {
                place(runner.state_mut(), P1, "Gonti, Lord of Luxury", db);
                let aura = place(runner.state_mut(), p2, "Control Magic", db);
                {
                    let aura = runner.state_mut().objects.get_mut(&aura).unwrap();
                    aura.base_controller = Some(P1);
                    aura.controller = P1;
                }
                attach_to(runner.state_mut(), aura, lumberknot);
            }
        }
        engine::game::layers::mark_layers_full(runner.state_mut());
        engine::game::layers::evaluate_layers(runner.state_mut());
        assert!(
            drive_board_l(&mut runner, pair),
            "{leg}: {:?}",
            latest_verdict(runner.state())
        );
        assert_eq!(
            (
                offered_parts(&runner).0,
                lives(runner.state()),
                runner.state().objects[&lumberknot].base_controller
            ),
            (IterationCount::Fixed(9), vec![20, 6, 18], Some(p2)),
            "{leg}: reach"
        );
        let (state, committed) = committed_take(&runner, 9);
        assert_eq!(
            (committed, lives(&state), winner(&state)),
            (9, vec![20, 0, 0], Some(P0)),
            "{leg}: unconceded"
        );
        let mut runner = withdrawn_by_concession(&mut runner, p2, 9, leg);
        let bearer = |state: &GameState| {
            let object = &state.objects[&lumberknot];
            (
                object.zone,
                (object.zone == Zone::Battlefield).then_some(object.controller),
            )
        };
        assert_eq!(
            (lives(runner.state()), bearer(runner.state())),
            (vec![20, 6, 18], left),
            "{leg}: withdrawn"
        );
        let (count, scope, p1_life, counters) = again;
        assert!(
            redrive_board_l(&mut runner, pair, None),
            "{leg}: offered again"
        );
        let (offered, _, certificate) = offered_parts(&runner);
        let period = certificate.per_cycle.expect("its period");
        assert_eq!(
            (
                offered,
                period.scope,
                lives(runner.state()),
                period.period.delta.life,
                period.period.delta.counters
            ),
            (
                IterationCount::Fixed(count),
                scope,
                vec![20, p1_life, 18],
                std::collections::BTreeMap::from([(P1, -2)]),
                counters
            ),
            "{leg}: offered again"
        );
        let (state, committed) = committed_take(&runner, count);
        assert_eq!(
            (committed, lives(&state), winner(&state), bearer(&state).0),
            (count, vec![20, 0, 18], Some(P0), left.0),
            "{leg}: the take of the offer made again"
        );
    }
}

/// CR 733.2a + CR 104.3a + CR 800.4a: three seats. Kiki-Jiki, Mirror Breaker ("{T}: Create a token
/// that's a copy of target nonlegendary creature you control, except it has haste.") copies Dryad
/// Arbor, a land creature entering under P0's control: Retreat to Coralhelm ("Landfall — Whenever a
/// land you control enters, choose one — • You may tap or untap target creature.") untaps
/// Kiki-Jiki, Scute Swarm ("Landfall — Whenever a land you control enters, create a 1/1 green
/// Insect creature token. If you control six or more lands, create a token that's a copy of this
/// creature instead.") makes an Insect, Cathars' Crusade ("Whenever a creature you control enters,
/// put a +1/+1 counter on each creature you control.") grows each creature P0 controls, and P2's
/// Charismatic Conqueror ("Whenever an artifact or creature an opponent controls enters untapped,
/// they may tap that permanent. If they don't, you create a 1/1 white Vampire creature token with
/// lifelink.") makes P2 a Vampire for each entering creature P0 declines to tap. Each activation
/// repeats the last with more tokens, so P0 may shortcut it, and a take of the 3 offered commits 3.
/// P2's concession removes the Conqueror and its Vampires: the board the offer describes is gone,
/// so the offer is withdrawn, and P0's next activation repeats the loop without the Conqueror's
/// prompt, which is offered again and taken for the count offered.
#[test]
fn a_concession_withdraws_a_mirror_breaker_offer_and_the_loop_is_offered_again() {
    let Some(db) = shared_card_db() else { return };
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let arbor = scenario.add_real_card(P0, "Dryad Arbor", Zone::Battlefield, db);
    for card in [
        "Retreat to Coralhelm",
        "Forest",
        "Scute Swarm",
        "Cathars' Crusade",
    ] {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    let conqueror = scenario.add_real_card(p2, "Charismatic Conqueror", Zone::Battlefield, db);
    for seat in [P0, P1, p2] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let aim = |legal: &[TargetRef], at: ObjectId| {
        let at = TargetRef::Object(at);
        Some(if legal.contains(&at) {
            at
        } else {
            legal[0].clone()
        })
    };
    // Whether an offer stands once the stack settles.
    let settle_kiki = |runner: &mut GameRunner| -> bool {
        for _ in 0..20_000 {
            let action = match &runner.state().waiting_for {
                WaitingFor::LoopShortcut { .. } => return true,
                WaitingFor::GameOver { .. } => return false,
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return false,
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::OptionalEffectChoice { source_id, .. } => {
                    GameAction::DecideOptionalEffect {
                        accept: *source_id != conqueror,
                    }
                }
                WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                },
                WaitingFor::AbilityModeChoice { .. } => {
                    GameAction::SelectModes { indices: vec![0] }
                }
                WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                    GameAction::ChooseTarget {
                        target: aim(&target_slots[0].legal_targets, kiki),
                    }
                }
                WaitingFor::TargetSelection { target_slots, .. } => GameAction::ChooseTarget {
                    target: aim(&target_slots[0].legal_targets, arbor),
                },
                WaitingFor::ChooseOneOfBranch { branches, .. } => GameAction::ChooseBranch {
                    index: (branches.iter())
                        .position(|branch| {
                            (branch.description.as_deref())
                                .is_some_and(|text| text.to_lowercase().contains("untap"))
                        })
                        .unwrap_or(0),
                },
                other => panic!("unhandled prompt {}", other.variant_name()),
            };
            runner.act(action).expect("the answer applies");
        }
        panic!("the stack did not settle");
    };
    // Activates Kiki-Jiki until an offer stands; whether one does.
    let drive = |runner: &mut GameRunner| -> bool {
        for _ in 0..12 {
            if settle_kiki(runner) {
                return true;
            }
            if runner.state().objects[&kiki].tapped {
                return false;
            }
            act(
                runner,
                GameAction::ActivateAbility {
                    source_id: kiki,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                },
            );
        }
        settle_kiki(runner)
    };
    assert!(drive(&mut runner), "offered");
    let tokens = |state: &GameState, seat: PlayerId| {
        (state.battlefield.iter())
            .filter(|id| state.objects[*id].is_token && state.objects[*id].controller == seat)
            .count()
    };
    let (count, _, certificate) = offered_parts(&runner);
    assert_eq!(
        (
            count,
            certificate.per_cycle.map(|period| period.scope),
            lives(runner.state()),
            tokens(runner.state(), P0),
            tokens(runner.state(), p2)
        ),
        (
            IterationCount::Fixed(3),
            Some(SignatureScope::OneRepetition),
            vec![20, 20, 20],
            4,
            3
        ),
        "reach"
    );
    assert_eq!(committed_take(&runner, 3).1, 3, "unconceded");
    let mut runner = withdrawn_by_concession(&mut runner, p2, 3, "conceded");
    assert!(drive(&mut runner), "offered again");
    let (count, _, certificate) = offered_parts(&runner);
    assert_eq!(
        certificate.per_cycle.map(|period| period.scope),
        Some(SignatureScope::OneRepetition),
        "offered again"
    );
    let IterationCount::Fixed(count) = count else {
        panic!("a counted offer: {count:?}");
    };
    assert!(count > 0, "offered again: a repetition");
    assert_eq!(
        committed_take(&runner, count).1,
        count,
        "the take of the offer made again"
    );
}

/// CR 733.2a + CR 701.24a: Slogurk, the Overslime ("Whenever a land card is put into your graveyard
/// from anywhere, put a +1/+1 counter on Slogurk.") on board L, Liliana milling two a repetition.
/// A take of 3 mills Swamps in repetitions 1 and 2 and Gaea's Blessing ("When this card is put into
/// your graveyard from your library, shuffle your graveyard into your library.") with a Lightning
/// Bolt in 3; each counter is one a milled land put there, which the certificate relieves, so the
/// ∞ display marks none of Slogurk's. Over all Swamps the same holds; with Cathars' Crusade
/// ("Whenever a creature you control enters, put a +1/+1 counter on each creature you control.")
/// Slogurk outgrows its relief and Walking Corpse grows, and both are marked.
#[test]
fn the_unbounded_display_marks_only_growth_its_stretches_do_not_relieve() {
    let Some(db) = shared_card_db() else { return };
    let blessing = [("Gaea's Blessing", 4), ("Lightning Bolt", 5)];
    let slogurk = &["Slogurk, the Overslime"][..];
    let crusade = &["Slogurk, the Overslime", "Cathars' Crusade"][..];
    for (leg, cards, library, grown, marked) in [
        ("Blessing", slogurk, &blessing[..], 4, [false, false]),
        ("Swamps", slogurk, &[][..], 6, [false, false]),
        (
            "Blessing and Crusade",
            crusade,
            &blessing[..],
            7,
            [true, true],
        ),
    ] {
        let (mut runner, pair, _) = board_l(db, cards, &[], library);
        assert!(drive_board_l(&mut runner, pair), "{leg}");
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(
            (
                count,
                certificate.per_cycle.as_ref().map(|period| period.scope)
            ),
            (IterationCount::Fixed(1000), Some(SignatureScope::Unbounded)),
            "{leg}: reach"
        );
        let ids = [
            on_battlefield(runner.state(), "Slogurk, the Overslime"),
            on_battlefield(runner.state(), "Walking Corpse"),
        ];
        let counters = |state: &GameState| {
            card_counters(state, "Slogurk, the Overslime", CounterType::Plus1Plus1)
        };
        let (state, committed) = committed_take(&runner, 3);
        assert_eq!(
            (committed, counters(&state) - counters(runner.state())),
            (3, grown),
            "{leg}"
        );
        let display = state.unbounded_counter_targets.get(&P0);
        assert_eq!(
            ids.map(
                |id| display.is_some_and(|marked| marked.contains(&(id, CounterType::Plus1Plus1)))
            ),
            marked,
            "{leg}"
        );
    }
}

/// CR 733.2a: Gravecrawler loops on `AltarLoop` mill boards, Liliana the Repentant ("Whenever
/// another creature or planeswalker you control enters, mill two cards.") milling P0 each
/// repetition, each take of the offered count from the offer named. (a) Zulaport Cutthroat
/// ("Whenever this creature or another creature you control dies, each opponent loses 1 life and
/// you gain 1 life.") beside Phial of Galadriel ("If you would gain life while you have 5 or less
/// life, you gain twice that much life instead."): the doubling ends before the recorded index,
/// from which the twin holds the take. (b) Zulaport beside Vengeance Mission, whose seventh quest
/// counter comes in repetition 2. (c) Blood Artist ("Whenever this creature or another creature
/// dies, target player loses 1 life and you gain 1 life.") on four seats, aimed at P1 and re-aimed
/// at each seat left.
#[test]
fn a_mill_board_take_crossing_its_recorded_index_is_held_to_its_twin() {
    let Some(db) = shared_card_db() else { return };
    let mission = [("Vengeance Mission", VENGEANCE_MISSION)];
    let phial = [
        "Zulaport Cutthroat",
        "Phial of Galadriel",
        "Liliana the Repentant",
    ];
    let zulaport = ["Zulaport Cutthroat", "Liliana the Repentant"];
    let artist = ["Blood Artist", "Liliana the Repentant"];
    // (leg, board, offers skipped, offered count at lives, taken lives)
    let legs = [
        (
            "(a) from 1",
            AltarLoop::new(db, &phial, &[], &[], &[1, 20], &[90, 20], None),
            0,
            (19, vec![3, 19]),
            vec![24, 0],
        ),
        (
            "(a) from 3",
            AltarLoop::new(db, &phial, &[], &[], &[3, 20], &[90, 20], None),
            0,
            (19, vec![5, 19]),
            vec![25, 0],
        ),
        (
            "(a) from 3, second offer",
            AltarLoop::new(db, &phial, &[], &[], &[3, 20], &[90, 20], None),
            1,
            (18, vec![7, 18]),
            vec![25, 0],
        ),
        (
            "(b)",
            AltarLoop::new(db, &zulaport, &mission, &[], &[20, 14], &[90, 20], Some(P1))
                .with_quest_counters(4),
            0,
            (5, vec![21, 12]),
            vec![25, -1],
        ),
        (
            "(c)",
            AltarLoop::new(
                db,
                &artist,
                &[],
                &[],
                &[20, 4, 20, 20],
                &[150, 20, 20, 20],
                Some(P1),
            ),
            0,
            (43, vec![21, 3, 20, 20]),
            vec![64, 0, 0, 0],
        ),
    ];
    for (leg, mut board, skipped, offered, end) in legs {
        for _ in 0..skipped {
            board.offer_at(None).expect("an offer to skip");
            board.decline();
        }
        let count = board.offer_at(None).expect("an offer");
        assert_eq!((count, lives(board.state())), offered, "{leg}: offered");
        let after = taken(board.state(), count);
        assert_eq!((lives(&after), winner(&after)), (end, Some(P0)), "{leg}");
    }
}

/// CR 733.2a + CR 401.2: board L with P1's Syr Konrad and P0's Vengeance Mission on two quest
/// counters, offered a counted 6. The Mission's seventh counter comes in repetition 4, inside the
/// count, and the Bears milled in repetition 3 cost P0 1 within that repetition's replayed charge,
/// so all 6 are delivered: P0 19 to 12 and P1 19 to 10; over all Swamps P0 ends at 13.
#[test]
fn a_counted_take_crossing_a_quest_threshold_inside_its_count_is_delivered() {
    let Some(db) = shared_card_db() else { return };
    for (library, end) in [(bears(&[4]), [12, 10]), (vec![], [13, 10])] {
        let leg = format!("{library:?}");
        let (mut runner, pair, _, mission) =
            board_l_with(db, &[], &["Syr Konrad, the Grim"], &library, |scenario| {
                scenario
                    .add_enchantment_from_oracle(P0, "Vengeance Mission", VENGEANCE_MISSION)
                    .id()
            });
        (runner.state_mut().objects)
            .get_mut(&mission)
            .expect("the Mission")
            .counters_mut(Reader::Outside)
            .insert(quest(), 2);
        assert!(drive_board_l(&mut runner, pair), "{leg}");
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(
            (
                count,
                certificate.per_cycle.as_ref().map(|period| period.scope),
                lives(runner.state())
            ),
            (
                IterationCount::Fixed(6),
                Some(SignatureScope::OneRepetition),
                vec![19, 19]
            ),
            "{leg}: reach"
        );
        let (state, committed) = committed_take(&runner, 6);
        assert_eq!((committed, lives(&state)), (6, end.to_vec()), "{leg}");
        assert_eq!(quest_counters(&state, mission), 9, "{leg}");
    }
}

/// CR 733.2a + CR 508.1b + CR 510.1a + CR 613.4c: on four seats, Hellkite Charger ("Whenever this
/// creature attacks, you may pay {5}{R}{R}. If you do, untap all attacking creatures and after this
/// phase, there is an additional combat phase.") wearing Bear Umbra ("Enchanted creature gets +2/+2
/// and has "Whenever this creature attacks, untap all lands you control."") beside Moraug, Fury of
/// Akoum ("Each creature you control gets +1/+0 for each time it has attacked this turn."), offered
/// at its second combat's attack triggers (CR 508.1m) with the record attacking P1 every
/// repetition. Repetition k deals 8 + k with the attack already declared, then declares the next
/// (CR 500.8). A take of 10 declaring P2 from repetition 1 re-answers there, so the twin holds every
/// repetition: P1 takes 9 and P2 10 through 18, 200 to 74, and the take ends at its proposed point
/// (CR 733.2c) with P0 to act. Declaring P1 instead, P1 takes all 10, 192 to 57.
#[test]
fn a_first_repetition_defender_the_record_did_not_attack_is_held_to_its_twin() {
    let db = shared_card_db().expect("card db");
    let (runner, _) = charger_moraug_offer(4, db);
    let offered = runner.state().clone();
    assert_eq!(
        (offer_of(&offered).1, lives(&offered)),
        (IterationCount::Fixed(28), vec![20, 192, 200, 200]),
        "reach: the offer"
    );
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (group, ids) = defender_point(&offered, points);
    assert_eq!(
        ids.iter()
            .map(|(_, target)| target.clone())
            .collect::<Vec<_>>(),
        seats(&[P1, P2, P3])
    );
    for (defender, end) in [(1, [20, 183, 74, 200]), (0, [20, 57, 200, 200])] {
        let taken = submit_defenders(
            &bound,
            opportunity,
            group,
            10,
            &[(ids[defender].clone(), 10)],
        )
        .expect("the allocation is taken");
        assert_eq!(
            (lives(&taken), taken.waiting_for),
            (end.to_vec(), WaitingFor::Priority { player: P0 }),
            "{:?}",
            ids[defender].1
        );
    }
}

/// CR 733.2a + CR 733.2b + CR 508.1b + CR 510.1a + CR 613.4c: the Hellkite Charger, Moraug and Bear
/// Umbra offer above, declared at 10 attacking P2 once and then P1 nine times. Repetition 1 deals 9
/// to P1 and declares P2; repetition 2 deals 10 to P2; repetitions 3 to 10 deal 11 through 18 to
/// P1. Accepted, the take commits all 10. A responder refused at place 1 asks again at a later
/// place and is answered exactly as a fresh ask there, since the refused ask kept where the take
/// first re-answered.
#[test]
fn a_shorten_resumed_after_a_refused_place_is_answered_as_a_fresh_ask() {
    let db = shared_card_db().expect("card db");
    let (runner, _) = charger_moraug_offer(4, db);
    let offered = runner.state().clone();
    let (bound, view) = published_to_p0(&offered);
    let (opportunity, points) = shortcut_schema(&view).expect("a shortcut schema");
    let (group, ids) = defender_point(&offered, points);
    let mut declared = bound.clone();
    submit_interaction(
        &mut declared,
        P0,
        defender_submission(
            opportunity,
            group,
            10,
            &[(ids[1].clone(), 1), (ids[0].clone(), 9)],
        ),
    )
    .expect("the allocation is declared");
    let WaitingFor::RespondToShortcut {
        player: responder, ..
    } = declared.waiting_for
    else {
        panic!("no response window: {:?}", declared.waiting_for);
    };

    let mut accepted = GameRunner::from_state(declared.clone());
    let committed = (accept(&mut accepted).iter())
        .filter_map(|event| match event {
            GameEvent::ShortcutRepetition { repetition, .. } => Some(*repetition),
            _ => None,
        })
        .max();
    assert_eq!(
        (
            committed,
            lives(accepted.state()),
            &accepted.state().waiting_for
        ),
        (
            Some(10),
            vec![20, 67, 190, 200],
            &WaitingFor::Priority { player: P0 }
        )
    );

    let shorten = |state: &mut GameState, at_iteration: u32| {
        engine::game::engine::apply(
            state,
            responder,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Shorten { at_iteration },
            },
        )
        .map(|_| lives(state))
        .map_err(|error| format!("{error:?}"))
    };
    let refused = |place: u32| {
        Err(format!(
            "{:?}",
            EngineError::InvalidAction(format!(
                "Shortcut place {place}: {}",
                engine::game::engine::ShortenRefusal::NoDifferentChoice.reason()
            ))
        ))
    };
    let mut stepped = declared.clone();
    assert_eq!(shorten(&mut stepped, 1), refused(1));
    for place in [2, 3, 5] {
        let direct = shorten(&mut declared.clone(), place);
        assert_eq!(direct, refused(place), "place {place}: direct");
        assert_eq!(
            shorten(&mut stepped.clone(), place),
            direct,
            "place {place}: resumed"
        );
    }
}

/// CR 603.2 + CR 733.2a: Narcomoeba ("When this card is put into your graveyard from your library,
/// you may put it onto the battlefield.") and Creeping Chill ("When Creeping Chill is put into your
/// graveyard from your library, you may exile it. ...") ask their controller at resolution
/// (CR 603.5), which no recorded answer covers, so the take performs the repetition that mills
/// them until they are public and stops at P0's priority with their triggers on the stack.
#[test]
fn an_optional_own_trigger_milled_by_liliana_stays_a_decision_window() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pair, _) = board_l(db, &[], &[], &[]);
    assert!(
        drive_board_l(&mut runner, pair),
        "reach: all Swamps is offered"
    );
    take(&mut runner, 15);
    assert_eq!(
        runner.state().players[0].library.len(),
        8,
        "reach: 15 delivered"
    );
    for card in ["Narcomoeba", "Creeping Chill"] {
        let (mut runner, pair, placed) = board_l(db, &[], &[], &[(card, 18)]);
        assert!(drive_board_l(&mut runner, pair), "{card}: offered");
        let from = engine::game::perf_counters::take_cost_records().len();
        take(&mut runner, 15);
        let records = engine::game::perf_counters::take_cost_records().split_off(from);
        let delivered: Vec<u32> = records.iter().map(|take| take.delivered).collect();
        assert_eq!(delivered, [9], "{card}");
        let state = runner.state();
        assert_eq!(state.objects[&placed[0]].zone, Zone::Graveyard, "{card}");
        assert_eq!(stack_sources(state).last(), Some(&card), "{card}");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{card}"
        );
    }
}

/// [`altar_board`] beside Liliana the Repentant with 30 more Swamps in P0's library, a Narcomoeba
/// on top and another at index 30; the Altar, Gravecrawler and the two Narcomoebas.
fn narcomoeba_board(db: &CardDatabase) -> (GameRunner, (ObjectId, ObjectId), [ObjectId; 2]) {
    let (mut runner, altar, gravecrawler) = altar_board(Some("Liliana the Repentant"), db);
    let state = runner.state_mut();
    let swamp = db.get_face_by_name("Swamp").expect("card in fixture");
    for _ in 0..30 {
        engine::game::deck_loading::create_object_from_card_face(state, swamp, P0);
    }
    let face = db.get_face_by_name("Narcomoeba").expect("card in fixture");
    let narcomoebas =
        [(); 2].map(|()| engine::game::deck_loading::create_object_from_card_face(state, face, P0));
    let library = &mut state.players[0].library;
    library.retain(|id| !narcomoebas.contains(id));
    library.push_front(narcomoebas[0]);
    library.insert(30, narcomoebas[1]);
    (runner, (altar, gravecrawler), narcomoebas)
}

/// The Narcomoeba board driven to its offer: the first Narcomoeba's may is answered with `stored`
/// remembered for the same card, or declined unremembered; whether its prompt offered the
/// same-card choice.
fn narcomoeba_offered(
    db: &CardDatabase,
    stored: Option<AutoMayChoice>,
) -> (GameRunner, [ObjectId; 2], bool) {
    let (mut runner, (altar, gravecrawler), narcomoebas) = narcomoeba_board(db);
    let score = |action: &GameAction| {
        2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
    };
    cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
    let mut available = None;
    for _ in 0..400 {
        match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice {
                same_card_may_trigger_choice_available,
                ..
            } => {
                available = Some(*same_card_may_trigger_choice_available);
                let action = match stored {
                    Some(choice) => GameAction::DecideOptionalEffectAndRemember {
                        choice,
                        scope: MayTriggerAutoChoiceScope::SameCard,
                    },
                    None => GameAction::DecideOptionalEffect { accept: false },
                };
                act(&mut runner, action);
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            _ => answer(&mut runner, &score),
        }
    }
    let available = available.expect("reach: the first Narcomoeba asks its may");
    let offered = (0..6).any(|_| {
        [true, false].into_iter().any(|activates| {
            if activates {
                let index = ability(runner.state(), altar, true);
                activate(&mut runner, altar, index);
            } else {
                cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
            }
            settle(&mut runner, &score);
            is_offer(runner.state())
        })
    });
    assert!(offered, "{stored:?}: {:?}", latest_verdict(runner.state()));
    (runner, narcomoebas, available)
}

/// CR 603.5 + CR 400.7e + CR 733.2a: Narcomoeba ("When this card is put into your graveyard from
/// your library, you may put it onto the battlefield.") asks from the graveyard it moved to, where
/// its controller may remember the answer for the same card. A Liliana the Repentant take answers
/// a later Narcomoeba's may with a stored decline; a stored accept puts it onto the battlefield,
/// firing Liliana beyond the holder's-view replay, so the take performs the repetition that mills
/// it until it is public, its trigger waiting at P0's priority, as it does with no stored answer.
#[test]
fn a_liliana_take_answers_a_milled_narcomoeba_with_the_stored_same_card_answer() {
    let Some(db) = shared_card_db() else { return };
    let library = |state: &GameState| state.players[0].library.len();

    let (mut runner, [_, planted], available) = narcomoeba_offered(db, Some(AutoMayChoice::Accept));
    assert!(available, "reach: the same-card choice is offered");
    let at_offer = &runner.state().players[0].library;
    assert_eq!(at_offer.index_of(&planted), Some(24), "reach");
    let before = library(runner.state());
    take(&mut runner, 15);
    let after = runner.state();
    assert_eq!(before - library(after), 26);
    assert_eq!(after.objects[&planted].zone, Zone::Graveyard);
    assert_eq!(stack_sources(after).last(), Some(&"Narcomoeba"));
    assert!(matches!(
        after.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    let (runner, [first, planted], _) = narcomoeba_offered(db, Some(AutoMayChoice::Decline));
    assert_eq!(runner.state().objects[&first].zone, Zone::Graveyard);
    let (after, split) = taken_split(&runner, 15);
    assert_eq!(library(runner.state()) - library(&after), 30);
    assert_eq!(after.objects[&planted].zone, Zone::Graveyard);
    assert_eq!(split, (15, 4, 11));

    let (mut runner, [_, planted], _) = narcomoeba_offered(db, None);
    take(&mut runner, 15);
    let after = runner.state();
    assert_eq!(after.objects[&planted].zone, Zone::Graveyard);
    assert_eq!(stack_sources(after).last(), Some(&"Narcomoeba"));
    assert!(matches!(
        after.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 603.5 + CR 400.7e: Pawn of Ulamog ("Whenever this creature or another nontoken creature you
/// control dies, you may create a 0/1 colorless Eldrazi Spawn creature token.") sacrificed while
/// Walking Corpse's death trigger waits answers that trigger from its graveyard, as a new object
/// whose trigger is not about its own move there, so the same-card choice is not offered.
#[test]
fn a_dead_pawn_of_ulamogs_trigger_for_another_creature_offers_no_same_card_choice() {
    let Some(db) = shared_card_db() else { return };
    for hostile in [false, true] {
        let (mut runner, altar, _) = altar_board(Some("Pawn of Ulamog"), db);
        let named = |runner: &GameRunner, name: &str| {
            let state = runner.state();
            state
                .battlefield
                .iter()
                .copied()
                .find(|id| state.objects[id].name == name)
                .unwrap_or_else(|| panic!("no {name}"))
        };
        let (corpse, pawn) = (
            named(&runner, "Walking Corpse"),
            named(&runner, "Pawn of Ulamog"),
        );
        let sacrifice = |runner: &mut GameRunner, victim: ObjectId| {
            let index = ability(runner.state(), altar, true);
            activate(runner, altar, index);
            let score = |action: &GameAction| {
                2 * names(&[victim])(action) + chooses_color(ManaType::Black)(action)
            };
            for _ in 0..20 {
                if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                    return;
                }
                answer(runner, &score);
            }
            panic!("the sacrifice did not settle");
        };
        sacrifice(&mut runner, corpse);
        if hostile {
            sacrifice(&mut runner, pawn);
            assert_eq!(runner.state().objects[&pawn].zone, Zone::Graveyard);
        }
        let mut prompts = Vec::new();
        for _ in 0..400 {
            let state = runner.state();
            match &state.waiting_for {
                WaitingFor::OptionalEffectChoice {
                    same_card_may_trigger_choice_available,
                    ..
                } => {
                    prompts.push((*same_card_may_trigger_choice_available, state.stack.len()));
                    act(
                        &mut runner,
                        GameAction::DecideOptionalEffect { accept: false },
                    );
                }
                WaitingFor::Priority { .. } if state.stack.is_empty() => break,
                WaitingFor::Priority { .. } => {
                    runner.pass_holding_team().expect("the holding team passes");
                }
                other => panic!("unhandled prompt {}", other.variant_name()),
            }
        }
        // The last prompt is Walking Corpse's, answered with the stack empty.
        assert_eq!(
            prompts.last(),
            Some(&(!hostile, 0)),
            "hostile {hostile}: {prompts:?}"
        );
        assert_eq!(prompts.len(), 1 + usize::from(hostile));
    }
}

/// CR 401.2 + CR 603.3a + CR 704.5a + CR 733.2a: Syr Konrad under P1 damages P0, the proposer, 1 a
/// repetition for Gravecrawler's death, and the offer assumes both hidden cards each repetition
/// mills are creature cards: at 19 life, 19 − 3·6 = 1 and a seventh repetition would leave −2.
#[test]
fn a_syr_konrad_opposing_a_liliana_period_is_offered_what_its_hidden_cards_allow() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pair, _) = board_l(db, &[], &["Syr Konrad, the Grim"], &[]);
    assert!(
        drive_board_l(&mut runner, pair),
        "{:?}",
        latest_verdict(runner.state())
    );
    assert_eq!(lives(runner.state()), [19, 20]);
    assert_eq!(offered_parts(&runner).0, IterationCount::Fixed(6));
    take(&mut runner, 6);
    assert_eq!(lives(runner.state()), [13, 20], "the Swamps fire nothing");
}

/// CR 121.4 + CR 733.2a: every count the offer states leaves the proposer cards to draw, so its
/// declare is the suggestion, read through the repetitions the counting replay applied.
#[test]
fn a_counted_mill_applied_in_its_middle_declares_its_suggestion() {
    let db = shared_card_db().expect("card db");
    let (mut runner, pair, _) = board_l(db, &[], &["Syr Konrad, the Grim"], &[]);
    assert!(drive_board_l(&mut runner, pair));
    assert_counted_draw_offer(runner.state(), -2);
    assert_eq!(offered_parts(&runner).0, IterationCount::Fixed(6));
    assert_eq!(runner.state().library_of(P0).len(), 38);
    let declare = ai_declare(runner.state());
    assert!(matches!(
        declare,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(6),
            ..
        }
    ));
    take_declared(&mut runner, declare);
    assert_eq!(lives(runner.state())[0], 13);
    assert_eq!(runner.state().library_of(P0).len(), 26);
}

/// Board L with three Zulaport Cutthroat under P0 at 40 life and Syr Konrad, the Grim under P1 at
/// 21, P0's library holding `library`.
fn zulaport_konrad_board(
    db: &CardDatabase,
    library: &[(&str, usize)],
) -> (GameRunner, (ObjectId, ObjectId), Vec<ObjectId>) {
    let (runner, pair, placed, ()) = board_l_with(
        db,
        &["Zulaport Cutthroat"; 3],
        &["Syr Konrad, the Grim"],
        library,
        |scenario| {
            scenario.with_life(P0, 40);
            scenario.with_life(P1, 21);
        },
    );
    (runner, pair, placed)
}

/// CR 401.2 + CR 603.2 + CR 704.5a + CR 733.2a: Zulaport Cutthroat ("Whenever this creature or
/// another creature you control dies, each opponent loses 1 life and you gain 1 life.") three
/// times under P0 and Syr Konrad, the Grim ("Whenever another creature dies, or a creature card
/// is put into a graveyard from anywhere other than the battlefield, or a creature card leaves
/// your graveyard, Syr Konrad deals 1 damage to each opponent.") under P1. Each repetition P1
/// loses 3 and P0 gains 3, less 1 for Gravecrawler's death and 1 for each creature card milled:
/// +2 over two Swamps, +1 over one Grizzly Bears, 0 over two. The offer states P0 at the worst
/// case, both hidden cards creatures, so every library is within the statement: a take of 6
/// commits 6 and P1 dies in the sixth, where Konrad's trigger, above the Cutthroats', resolves
/// first and the third Cutthroat ends the game.
#[test]
fn an_opposing_konrads_charge_bounds_the_proposers_stated_life() {
    let Some(db) = shared_card_db() else { return };
    let every: Vec<usize> = (0..30).collect();
    // Per library: P0's life after each of the five whole repetitions, and the sixth's +3 − 1 −
    // its creature cards.
    for (case, library, gained) in [
        ("Swamps", vec![], 2 * 5 + 2),
        ("Grizzly Bears", bears(&every), 0),
        ("a Grizzly Bears at depth 4", bears(&[4]), 2 * 4 + 1 + 2),
    ] {
        let (mut runner, pair, placed) = zulaport_konrad_board(db, &library);
        assert!(
            drive_board_l(&mut runner, pair),
            "{case}: {:?}",
            latest_verdict(runner.state())
        );
        let at = lives(runner.state());
        assert_eq!(at[1], 18, "{case}: one cycle before the offer");
        let (count, _, certificate) = offered_parts(&runner);
        assert_eq!(count, IterationCount::Fixed(6), "{case}");
        let period = certificate.per_cycle.expect("stated").period;
        assert_eq!(
            (period.delta.life.get(&P0), period.delta.life.get(&P1)),
            (None, Some(&-3)),
            "{case}: P0 states +2 less two hidden firings"
        );
        assert_eq!(period.hidden_charge, 2, "{case}");
        if let Some(&bear) = placed.first() {
            let depth = runner.state().players[0].library.index_of(&bear);
            assert!(matches!(depth, Some(0 | 4)), "{case}: reach {depth:?}");
        }
        let (state, committed) = committed_take(&runner, 6);
        assert_eq!(committed, 6, "{case}");
        assert_eq!(
            lives(&state),
            [at[0] + gained, 0],
            "{case}: P0 within its statement"
        );
        assert!(
            matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) }),
            "{case}: {:?}",
            state.waiting_for
        );
    }
}

/// CR 603.2d + CR 614.1a + CR 603.7a + CR 702.15b: beside board L's opposing Syr Konrad, each of
/// these makes one of Konrad's firings cost P0 2 where the offer's charge prices a hidden milled
/// card at 1, so none is offered: Furnace of Rath ("If a source would deal damage to a permanent
/// or player, it deals double that damage to that permanent or player instead.") under P0; Annie
/// Joins Up ("If a triggered ability of a legendary creature you control triggers, that ability
/// triggers an additional time.") under P1; and Vizkopa Guildmage ("{1}{W}{B}: Target creature
/// gains lifelink until end of turn." / "{1}{W}{B}: Whenever you gain life this turn, each
/// opponent loses that much life.") under P1 with both abilities resolved on Konrad. Vizkopa
/// Guildmage is absent from the integration fixture, so it is built from its Oracle text.
#[test]
fn a_board_that_changes_a_hidden_firings_cost_is_not_offered() {
    let Some(db) = shared_card_db() else { return };
    let konrad = ["Syr Konrad, the Grim"];
    for (case, p0, p1) in [
        ("Furnace of Rath", &["Furnace of Rath"][..], &konrad[..]),
        (
            "Annie Joins Up",
            &[],
            &["Syr Konrad, the Grim", "Annie Joins Up"],
        ),
    ] {
        let (mut runner, pair, _) = board_l(db, p0, p1, &[]);
        assert!(!drive_board_l(&mut runner, pair), "{case}");
    }
    let (mut runner, pair, _, vizkopa) = board_l_with(db, &[], &konrad, &[], |scenario| {
        for land in ["Plains", "Swamp"] {
            for _ in 0..4 {
                scenario.add_real_card(P1, land, Zone::Battlefield, db);
            }
        }
        scenario
            .add_creature_from_oracle(
                P1,
                "Vizkopa Guildmage",
                2,
                2,
                "{1}{W}{B}: Target creature gains lifelink until end of turn.\n{1}{W}{B}: Whenever you gain life this turn, each opponent loses that much life.",
            )
            .id()
    });
    let syr_konrad = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == konrad[0])
        .expect("Syr Konrad");
    for (index, target) in [(1, None), (0, Some(syr_konrad))] {
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        runner.state_mut().priority_player = P1;
        let activation = runner.activate(vizkopa, index);
        match target {
            Some(target) => activation.target_objects(&[target]).resolve(),
            None => activation.resolve(),
        };
    }
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.state_mut().priority_player = P0;
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach: Vizkopa's delayed trigger"
    );
    assert!(
        engine::game::keywords::has_keyword(
            &runner.state().objects[&syr_konrad],
            &Keyword::Lifelink
        ),
        "reach: Konrad has lifelink"
    );
    assert!(!drive_board_l(&mut runner, pair), "Vizkopa Guildmage");
    let (mut runner, pair, _) = board_l(db, &[], &konrad, &[]);
    assert!(
        drive_board_l(&mut runner, pair),
        "reach: board L is offered"
    );
    assert_eq!(offered_parts(&runner).0, IterationCount::Fixed(6), "reach");
}

/// CR 603.2c + CR 733.2a: Grizzly Bears at offer depths 0, 2 and 4 are milled one in each of the
/// take's first three repetitions beside Syr Konrad, the Grim ("... or a creature card is put into
/// a graveyard from anywhere other than the battlefield, ... Syr Konrad deals 1 damage to each
/// opponent."); the first moves P1's life past the holder's-view replay, so a take of 9 commits
/// none and performs repetition 1 until that Bears is public.
#[test]
fn a_liliana_window_of_equal_counts_stops_at_its_first_creature_card() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pair, _) = board_l(db, &["Syr Konrad, the Grim"], &[], &bears(&[0, 2, 4]));
    assert!(drive_board_l(&mut runner, pair), "offered");
    assert_eq!(
        (offered_parts(&runner).0, lives(runner.state())),
        (IterationCount::Fixed(9), vec![20, 18])
    );
    let (state, committed) = committed_take(&runner, 9);
    assert_eq!(committed, 0);
    assert_eq!(lives(&state), [20, 17]);
    assert_eq!(stack_sources(&state).last(), Some(&"Syr Konrad, the Grim"));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 603.2c + CR 733.2a: beside Syr Konrad, the Grim, Grizzly Bears at offer depths 8 and 9 are
/// milled together in repetition 5, and one at depth 0 in repetition 1. Each repetition costs P1
/// 2, as offered, and each Bears 1 more, so a take of 9 commits none and performs repetition 1
/// until its Bears is public, and without the Bears at depth 0 a take of 7 commits the 4
/// repetitions before the pair's, P1 going 18 to 10, and performs the pair's until they are public,
/// Gravecrawler leaving P0's graveyard taking P1 to 9.
#[test]
fn two_creature_cards_milled_together_stop_the_take_at_their_repetition() {
    let Some(db) = shared_card_db() else { return };
    let konrad = ["Syr Konrad, the Grim"];
    let (mut runner, pair, _) = board_l(db, &konrad, &[], &bears(&[0, 8, 9]));
    assert!(drive_board_l(&mut runner, pair), "offered");
    assert_eq!(
        (offered_parts(&runner).0, lives(runner.state())),
        (IterationCount::Fixed(9), vec![20, 18])
    );
    let (state, committed) = committed_take(&runner, 9);
    assert_eq!(committed, 0);
    assert_eq!(lives(&state), [20, 17]);
    assert_eq!(stack_sources(&state).last(), Some(&"Syr Konrad, the Grim"));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    let (mut runner, pair, _) = board_l(db, &konrad, &[], &bears(&[8, 9]));
    assert!(drive_board_l(&mut runner, pair), "sibling: offered");
    let (state, split) = taken_split(&runner, 7);
    assert_eq!(split, (4, 5, 3), "sibling");
    assert_eq!(lives(&state), [20, 9], "sibling");
    assert_eq!(
        stack_sources(&state)[stack_sources(&state).len() - 2..],
        ["Syr Konrad, the Grim", "Syr Konrad, the Grim"],
        "sibling"
    );
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 603.2c + CR 733.2a: a Syr Konrad, the Grim under each player; each creature card milled
/// fires both. P0 at 19 is offered 6 (a repetition costs P0 1 visibly and 2 for its hidden milled
/// cards, CR 401.2); a Grizzly Bears at offer depth 0 moves both lives past the holder's-view
/// replay in repetition 1, so a take of 6 commits none and performs repetition 1 until the Bears is
/// public, both Konrads' triggers for it waiting at P0's priority.
#[test]
fn a_syr_konrad_under_each_player_stops_the_take_at_a_milled_creature_card() {
    let Some(db) = shared_card_db() else { return };
    let konrad = ["Syr Konrad, the Grim"];
    let (mut runner, pair, _) = board_l(db, &konrad, &konrad, &bears(&[0, 9]));
    assert!(drive_board_l(&mut runner, pair), "offered");
    assert_eq!(
        (offered_parts(&runner).0, lives(runner.state())),
        (IterationCount::Fixed(6), vec![19, 18])
    );
    let (state, committed) = committed_take(&runner, 6);
    assert_eq!(committed, 0);
    assert_eq!(lives(&state), [19, 17]);
    assert_eq!(
        stack_sources(&state)[stack_sources(&state).len() - 2..],
        ["Syr Konrad, the Grim", "Syr Konrad, the Grim"]
    );
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    let (mut runner, pair, _) = board_l(db, &konrad, &konrad, &[]);
    assert!(drive_board_l(&mut runner, pair), "reach: offered");
    let (state, _) = taken_split(&runner, 6);
    assert_eq!(lives(&state), [13, 6], "reach");
}

/// CR 120.3a + CR 733.2a: beside Syr Konrad, the Grim, Exquisite Blood ("Whenever an opponent
/// loses life, you gain that much life.") gains P0 what each of Konrad's firings costs P1, +2/−2 a
/// repetition. A Grizzly Bears milled fires Konrad once more than the holder's-view replay, and
/// Exquisite Blood with it, so a take stops in the first repetition that mills one, once that Bears
/// is public, Gravecrawler leaving P0's graveyard having moved 1 more: Bears at offer depths 0 and
/// 2 leave a take of 7 committing none, Bears at 4 and 6 a take of 6 committing 2, and over all
/// Swamps a take of 6 commits 6.
#[test]
fn a_hidden_firings_life_consequence_stops_the_take() {
    let Some(db) = shared_card_db() else { return };
    for (depths, count, committed) in [(&[0, 2][..], 7, 0), (&[4, 6][..], 6, 2), (&[][..], 6, 6)] {
        let (mut runner, pair, _) = board_l(
            db,
            &["Syr Konrad, the Grim", "Exquisite Blood"],
            &[],
            &bears(depths),
        );
        assert!(drive_board_l(&mut runner, pair), "{depths:?}: offered");
        assert_eq!(
            (offered_parts(&runner).0, lives(runner.state())),
            (IterationCount::Fixed(9), vec![22, 18]),
            "{depths:?}"
        );
        let (state, taken) = committed_take(&runner, count);
        assert_eq!(taken, committed, "{depths:?}");
        let moved = 2 * committed as i32 + i32::from(!depths.is_empty());
        assert_eq!(lives(&state), [22 + moved, 18 - moved], "{depths:?}");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{depths:?}"
        );
    }
}

/// The walk of each captured repetition of a take of `count` from `runner`'s offer performed in
/// full: its end and its occurrences' count.
fn repetition_walks(runner: &GameRunner, count: u32) -> Vec<(Option<u32>, usize)> {
    use engine::game::perf_counters::{arm_repetition_capture, take_repetition_captures};
    take_repetition_captures();
    arm_repetition_capture();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        take(&mut GameRunner::from_state(runner.state().clone()), count);
    }
    take_repetition_captures()
        .iter()
        .map(|capture| {
            engine::analysis::repetition_delta::repetition_walk_for_tests(
                &capture.start,
                &capture.end,
            )
            .expect("one turn")
        })
        .collect()
}

/// CR 603.2d + CR 733.2a: Annie Joins Up ("If a triggered ability of a legendary creature you
/// control triggers, that ability triggers an additional time.") beside Syr Konrad, the Grim
/// doubles Konrad's and Liliana's triggers, so a repetition mills four cards and each Grizzly
/// Bears milled costs P1 2 past the holder's-view replay: the Bears at offer depth 0 is milled in
/// repetition 1, so a take of 7 commits none and performs repetition 1 until both its mills are
/// public, P1 going 36 to 32. Without Annie Joins Up the Bears at offer depth 2 is milled in
/// repetition 2, so a take of 2 commits 1, P1 going 38 to 36, and performs repetition 2 until the
/// Bears is public, P1 at 35 with Konrad's trigger for it on the stack.
#[test]
fn a_doubled_firing_on_a_milled_creature_card_stops_the_take() {
    let Some(db) = shared_card_db() else { return };
    // Liliana's doubled trigger mills four cards before the offer, two more than `board_l`
    // places for, so each depth is offset by 2.
    let board = |p0: &[&str]| {
        let (mut runner, pair, _) = board_l(db, p0, &[], &bears(&[2, 8, 18]));
        runner.state_mut().players[1].life = 40;
        assert!(drive_board_l(&mut runner, pair), "{p0:?}: offered");
        runner
    };
    let runner = board(&["Syr Konrad, the Grim", "Annie Joins Up"]);
    assert_eq!(
        (offered_parts(&runner).0, lives(runner.state())),
        (IterationCount::Fixed(9), vec![20, 36])
    );
    let (state, committed) = committed_take(&runner, 7);
    assert_eq!(committed, 0);
    assert_eq!(lives(&state), [20, 32]);
    assert!(state.stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    let runner = board(&["Syr Konrad, the Grim"]);
    assert_eq!(
        (offered_parts(&runner).0, lives(runner.state())),
        (IterationCount::Fixed(19), vec![20, 38]),
        "reach"
    );
    let (state, committed) = committed_take(&runner, 2);
    assert_eq!(committed, 1);
    assert_eq!(lives(&state), [20, 35]);
    assert_eq!(stack_sources(&state).last(), Some(&"Syr Konrad, the Grim"));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 603.2d + CR 733.2a: Panharmonicon ("If an artifact or creature entering causes a triggered
/// ability of a permanent you control to trigger, that ability triggers an additional time.")
/// makes Liliana's trigger resolve twice a repetition, four cards milled, while each Grizzly Bears
/// still triggers Syr Konrad, the Grim once, 1 past the holder's-view replay. Both Bears sets hold
/// offer depth 0, so a take of 9 commits none and performs repetition 1 until its second mill is
/// public, Gravecrawler and the Bears having dealt P1 1 each; over all Swamps it commits 9 and P1
/// dies.
#[test]
fn two_mills_in_one_repetition_stop_the_take_at_a_creature_card() {
    let Some(db) = shared_card_db() else { return };
    let p0 = ["Syr Konrad, the Grim", "Panharmonicon"];
    // Liliana's doubled trigger mills four cards before the offer, two more than `board_l`
    // places for, so each depth is offset by 2.
    let at = |depths: &[usize]| -> Vec<(&str, usize)> {
        depths.iter().map(|&d| ("Grizzly Bears", d + 2)).collect()
    };
    for depths in [&[0, 6, 12, 14][..], &[0, 4, 14][..]] {
        let (mut runner, pair, _) = board_l(db, &p0, &[], &at(depths));
        assert!(drive_board_l(&mut runner, pair), "{depths:?}: offered");
        assert_eq!(
            (offered_parts(&runner).0, lives(runner.state())),
            (IterationCount::Fixed(9), vec![20, 18]),
            "{depths:?}"
        );
        let (state, committed) = committed_take(&runner, 9);
        assert_eq!(committed, 0, "{depths:?}");
        assert_eq!(lives(&state), [20, 16], "{depths:?}");
        assert!(state.stack.is_empty(), "{depths:?}");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{depths:?}"
        );
    }
    let (mut runner, pair, _) = board_l(db, &p0, &[], &[]);
    assert!(drive_board_l(&mut runner, pair), "reach: offered");
    let (state, (delivered, ..)) = taken_split(&runner, 9);
    assert_eq!((delivered, state.players[1].life), (9, 0), "reach");
}

/// CR 400.7 + CR 733.1b: board L's grouped re-base of a repetition onto the next moves a position
/// a repetition appends to a zone (the two milled cards' and Gravecrawler's graveyard positions)
/// by the destination's start-length difference, so each re-based slice equals the performed one.
#[test]
fn a_grouped_rebase_moves_an_appended_position_by_the_start_length_difference() {
    use engine::analysis::repetition_delta::{
        grouped_rebase_for_tests, position_eq, slice_between,
    };
    use engine::game::perf_counters::{arm_repetition_capture, take_repetition_captures};
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pair, _) = board_l(db, &[], &[], &[]);
    assert!(drive_board_l(&mut runner, pair), "offered");
    take_repetition_captures();
    arm_repetition_capture();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        take(&mut GameRunner::from_state(runner.state().clone()), 6);
    }
    let captures = take_repetition_captures();
    assert_eq!(captures.len(), 6, "reach: every repetition captured");
    for b in 0..captures.len() - 2 {
        let [first, second, third] = [&captures[b], &captures[b + 1], &captures[b + 2]];
        let rebased = grouped_rebase_for_tests(
            [&first.start, &second.start, &second.end],
            [&second.start, &third.start],
        )
        .expect("reach: re-based");
        let performed = slice_between(&third.start, &third.end).expect("one turn");
        assert!(position_eq(&rebased, &performed), "repetition {}", b + 2);
    }
}

/// CR 733.1 + CR 733.2a + CR 117.4: the Altar + Gravecrawler period's replay submits every seat's
/// pass, so a passing mode P1 set before the period answers none of its choices. Under each mode
/// the take of 10 casts spells 2 through 11 with Aetherflux Reservoir ("Whenever you cast a spell,
/// you gain 1 life for each spell you've cast this turn."), 65 life for P0 and nothing for P1,
/// batched exactly as performed, and P1 keeps its mode after the take.
#[test]
fn a_standing_passing_mode_keeps_the_take_batched_and_survives_it() {
    use engine::analysis::repetition_delta::repetition_state_diff;
    use engine::game::perf_counters::period_batch_counters;
    use engine::game::period_batch::PerformEveryRepetition;
    use engine::types::game_state::PriorityPassingMode;
    for mode in [
        PriorityPassingMode::Standard,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::AutoPass,
        PriorityPassingMode::FullControl,
    ] {
        let Some(runner) =
            altar_payoffs_offered_after(&["Genesis Chamber", "Aetherflux Reservoir"], |state| {
                let pick = GameAction::pick_priority_passing_mode(state, P1, mode);
                engine::game::engine::apply(state, P1, pick).expect("P1 sets its passing mode");
            })
        else {
            return;
        };
        let offer = runner.state();
        assert!(
            matches!(&offer.waiting_for, WaitingFor::LoopShortcut { schema, .. }
                if schema.iteration_count == IterationCount::Fixed(1000)),
            "{mode:?}: {}",
            offer.waiting_for.variant_name()
        );
        assert_eq!(lives(offer), [21, 20], "{mode:?}");
        let mut batched = offer.clone();
        let counted = period_batch_counters();
        take_recorded(&mut batched, 10);
        let counted = period_batch_counters().since(counted);
        let mut performed = offer.clone();
        {
            let _every = PerformEveryRepetition::enter();
            take_recorded(&mut performed, 10);
        }
        assert!(
            repetition_state_diff(&batched, &performed).is_empty(),
            "{mode:?}"
        );
        assert_eq!(lives(&batched), [86, 20], "{mode:?}");
        assert_eq!(lives(&performed), [86, 20], "{mode:?}");
        assert_eq!((counted.applied, counted.performed), (7, 3), "{mode:?}");
        assert_eq!(
            batched.priority_passing_modes, offer.priority_passing_modes,
            "{mode:?}"
        );
    }
}

/// The proposer's draft declaration of `count` at the offer a state stands on: the first targets
/// or defender point allocating `(candidate index, amount)` pairs, naming nothing when there are
/// none, and every other open point its first candidate.
pub(super) struct Draft {
    proposer: PlayerId,
    bound: GameState,
    submission: InteractionSubmission,
    /// The allocated point's candidate ids, in published order.
    pub(super) ids: Vec<engine::types::interaction::InteractionChoiceId>,
    pub(super) published: Vec<engine::types::interaction::InteractionShortcutPreview>,
    pub(super) period: Option<engine::types::interaction::InteractionShortcutPeriod>,
    pub(super) answer: engine::types::interaction::InteractionPreview,
}

impl Draft {
    pub(super) fn at(state: &GameState, count: u32, allocation: &[(usize, u32)]) -> Self {
        use engine::game::interaction::preview_interaction;
        use engine::types::interaction::{
            AmountAssignment, InteractionPreviewRequest, PreviewRequestId,
        };
        let WaitingFor::LoopShortcut { proposer, .. } = state.waiting_for else {
            panic!("reach: an offer, got {:?}", state.waiting_for);
        };
        let mut bound = state.clone();
        bind_interaction_authority(&mut bound, InteractionSessionId("draft".into()))
            .expect("valid interaction authority binding");
        let filtered = filter_state_for_viewer(&bound, proposer);
        let view = derive_viewer_interaction(&bound, &filtered, proposer);
        let (interaction_id, points, published, period) = view
            .opportunities
            .iter()
            .find_map(|opportunity| match &opportunity.response {
                InteractionOpportunityResponse::Schema {
                    spec:
                        InteractionResponseSpec::Shortcut {
                            points,
                            preview,
                            period,
                            ..
                        },
                    ..
                } => Some((
                    opportunity.interaction_id.clone(),
                    points.clone(),
                    preview.clone(),
                    period.clone(),
                )),
                InteractionOpportunityResponse::Schema { .. }
                | InteractionOpportunityResponse::ExactChoices { .. } => None,
            })
            .expect("reach: the offer publishes a shortcut schema");
        let allocated = points
            .iter()
            .find(|point| {
                matches!(
                    point.kind,
                    InteractionShortcutPointKind::Targets | InteractionShortcutPointKind::Defender
                )
            })
            .expect("reach: the offer publishes an allocation point");
        let pins = (points.iter().filter(|point| !point.read_only))
            .map(|point| {
                if point.group != allocated.group {
                    return InteractionShortcutPin {
                        group: point.group,
                        choice_ids: point.candidate_ids.first().cloned().into_iter().collect(),
                        amounts: Vec::new(),
                    };
                }
                let amounts: Vec<AmountAssignment> = allocation
                    .iter()
                    .map(|&(at, amount)| AmountAssignment {
                        choice_id: point.candidate_ids[at].clone(),
                        amount,
                    })
                    .collect();
                InteractionShortcutPin {
                    group: point.group,
                    choice_ids: amounts.iter().map(|a| a.choice_id.clone()).collect(),
                    amounts,
                }
            })
            .collect();
        let submission = InteractionSubmission {
            interaction_id,
            response: InteractionResponse::Shortcut {
                decision: InteractionShortcutDecision::Fixed { iterations: count },
                pins,
            },
        };
        let answer = preview_interaction(
            &bound,
            proposer,
            &InteractionPreviewRequest {
                request_id: PreviewRequestId("draft".into()),
                interaction_id: submission.interaction_id.clone(),
                response: submission.response.clone(),
            },
        );
        Self {
            proposer,
            ids: allocated.candidate_ids.clone(),
            bound,
            submission,
            published,
            period,
            answer,
        }
    }

    /// The element the proposer's confirmable preview states.
    pub(super) fn element(&self) -> &engine::types::interaction::InteractionShortcutPreview {
        assert_eq!(
            self.answer.status,
            engine::types::interaction::InteractionPreviewStatus::Confirmable
        );
        (self.answer.shortcut_preview.as_ref()).expect("a confirmable draft states its element")
    }

    pub(super) fn published_at(
        &self,
        count: u32,
    ) -> &engine::types::interaction::InteractionShortcutPreview {
        (self.published.iter().find(|element| element.count == count))
            .expect("reach: the count is published")
    }

    /// The draft submitted: the first responder, the element it is shown, and the state once
    /// every responder accepts.
    pub(super) fn take(
        &self,
    ) -> (
        PlayerId,
        Option<engine::types::interaction::InteractionShortcutPreview>,
        GameState,
    ) {
        let mut state = self.bound.clone();
        submit_interaction(&mut state, self.proposer, self.submission.clone())
            .expect("the draft is admitted");
        let mut reply = None;
        while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for.clone() {
            if reply.is_none() {
                let filtered = filter_state_for_viewer(&state, player);
                let view = derive_viewer_interaction(&state, &filtered, player);
                let declared = (view.opportunities.iter())
                    .find_map(|opportunity| match &opportunity.response {
                        InteractionOpportunityResponse::Schema {
                            spec: InteractionResponseSpec::ShortcutReply { declared, .. },
                            ..
                        } => Some(declared.clone()),
                        InteractionOpportunityResponse::Schema { .. }
                        | InteractionOpportunityResponse::ExactChoices { .. } => None,
                    })
                    .expect("reach: the responder is shown the proposal");
                reply = Some((player, declared));
            }
            let mut runner = GameRunner::from_state(state);
            act(
                &mut runner,
                GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                },
            );
            state = runner.state().clone();
        }
        let (responder, declared) = reply.expect("reach: a responder window opens");
        (responder, declared, state)
    }
}

pub(super) fn life_entry(
    seat: PlayerId,
    amount: i32,
) -> engine::types::interaction::InteractionShortcutPreviewEntry {
    engine::types::interaction::InteractionShortcutPreviewEntry {
        family: InteractionShortcutPreviewFamily::Life,
        player: Some(seat.0),
        amount,
    }
}

fn damage_on(state: &GameState, name: &str) -> u32 {
    (state.battlefield.iter())
        .map(|id| &state.objects[id])
        .find(|object| object.name == name)
        .unwrap_or_else(|| panic!("{name} on the battlefield"))
        .damage_marked(Reader::Outside)
}

/// CR 601.2c + CR 119.3: on the Devil board the candidates include objects, so no seat split
/// attributes Mayhem Devil's 1 damage over a declaration: a draft naming an object or the
/// controller states its partition alone, beside the published statement for the suggested P1.
#[test]
fn a_declaration_no_split_attributes_states_its_partition_only() {
    let db = shared_card_db().expect("card db");
    let (mut runner, altar, gravecrawler) = altar_board(Some("Mayhem Devil"), db);
    drain_to_offer(&mut runner, altar, gravecrawler, &[P1]);
    let offer = runner.state().clone();
    assert_eq!(lives(&offer), vec![20, 19]);

    // Candidates: P0, P1, Walking Corpse, Mayhem Devil.
    for (label, at, after, corpse_damage) in [
        // CR 120.3e: damage to a creature is marked on it.
        ("Walking Corpse", 2, vec![20, 19], 1),
        // CR 120.3a: damage to a player costs that player life.
        ("P0", 0, vec![19, 19], 0),
    ] {
        let draft = Draft::at(&offer, 1, &[(at, 1)]);
        let element = draft.element();
        assert_eq!(element.entries, vec![], "{label}");
        assert_eq!(element.allocation[0].choice_id, draft.ids[at], "{label}");
        assert_eq!(
            draft
                .period
                .as_ref()
                .and_then(|period| period.entries.clone()),
            Some(vec![life_entry(P1, -1)]),
            "{label}: the statement is still published"
        );
        let (responder, reply, taken) = draft.take();
        assert_eq!(responder, P1, "{label}");
        assert_eq!(
            reply.expect("the reply states the partition").entries,
            vec![],
            "{label}"
        );
        assert_eq!(lives(&taken), after, "{label}");
        assert_eq!(
            damage_on(&taken, "Walking Corpse"),
            corpse_damage,
            "{label}"
        );
    }

    // The proposer's domain holds objects; P1's reply's announced subjects are seats alone.
    let draft = Draft::at(&offer, 1, &[(1, 1)]);
    assert_eq!(draft.element().entries, vec![]);
    let (_, reply, taken) = draft.take();
    assert_eq!(
        reply.expect("the reply states the split").entries,
        vec![life_entry(P1, -1)]
    );
    assert_eq!(lives(&taken), vec![20, 18]);
}

/// CR 508.1b + CR 510.1b: Hellkite Charger already attacks P1, so moving the count's one defender
/// to P2 is stated as its partition alone, and the statement stays the suggested P1's.
#[test]
fn a_defender_split_with_no_charge_states_its_partition_only() {
    let db = shared_card_db().expect("card db");
    let (runner, _) = charger_moraug_offer(4, db);
    let offer = runner.state().clone();
    assert_eq!(lives(&offer), vec![20, 192, 200, 200]);

    // Candidates: P1, P2, P3.
    let draft = Draft::at(&offer, 1, &[(1, 1)]);
    let element = draft.element();
    assert_eq!(element.entries, vec![]);
    assert_eq!(element.allocation[0].choice_id, draft.ids[1]);
    let suggested = draft.published_at(1);
    assert_eq!(suggested.allocation[0].choice_id, draft.ids[0]);
    assert_eq!(
        draft
            .period
            .as_ref()
            .and_then(|period| period.entries.clone()),
        Some(suggested.entries.clone())
    );
    assert!(suggested.entries.contains(&life_entry(P1, -9)));

    let (_, reply, taken) = draft.take();
    assert_eq!(
        reply.expect("the reply states the partition").entries,
        vec![]
    );
    // 9 = Hellkite Charger's 5, Bear Umbra's +2 and Moraug's +2 for its second attack.
    assert_eq!(lives(&taken), vec![20, 183, 200, 200]);
}

/// CR 733.2a: the Devil board's suggestion is a one-seat `Constant` on P1 (the recorded
/// declaration, through `ShortcutDecisionSchema::suggestion`), and no split resolves, so the
/// default declaration aims Mayhem Devil at P1.
#[test]
fn the_default_declaration_on_a_constant_suggestion_is_the_suggested_seats() {
    let db = shared_card_db().expect("card db");
    let (mut runner, altar, gravecrawler) = altar_board(Some("Mayhem Devil"), db);
    drain_to_offer(&mut runner, altar, gravecrawler, &[P1]);
    let offer = runner.state().clone();
    assert_eq!(lives(&offer), vec![20, 19]);

    let draft = Draft::at(&offer, 1, &[]);
    let p1 = draft.ids[1].clone();
    let published = draft.published_at(1);
    assert_eq!(published.entries, vec![life_entry(P1, -1)]);
    assert_eq!(published.allocation[0].choice_id, p1);
    assert_eq!(draft.element().allocation[0].choice_id, p1);
    assert_eq!(
        draft
            .period
            .as_ref()
            .and_then(|period| period.entries.clone()),
        Some(vec![life_entry(P1, -1)])
    );
    let (_, reply, taken) = draft.take();
    assert_eq!(
        reply.expect("the reply states the split").entries,
        vec![life_entry(P1, -1)]
    );
    assert_eq!(lives(&taken), vec![20, 18]);

    let (_, _, taken) = Draft::at(&offer, 2, &[]).take();
    assert_eq!(lives(&taken), vec![20, 17]);
}

/// Geist of Saint Traft, Mirror-Style Master and Tilonalli's Summoner, printed, from MTGJSON.
fn tokens_made_attacking_cards() -> &'static CardDatabase {
    static DB: std::sync::OnceLock<CardDatabase> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/tokens_made_attacking_atomic.json");
        CardDatabase::from_mtgjson(&path).expect("parse the printed token makers")
    })
}

/// [`charger_board_on`] with each of `companions` on P0's battlefield, able to attack; the
/// Charger and the companions.
fn charger_beside(
    seats: u8,
    companions: &[&str],
    mode: LoopDetectionMode,
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("card db");
    let atomic = tokens_made_attacking_cards();
    let (mut runner, charger) = charger_board_on(seats, 7, true, &[], LoopDetectionMode::Off, db);
    let state = runner.state_mut();
    let before = state.turn_number.saturating_sub(1);
    let ids = companions
        .iter()
        .map(|name| {
            let source = if atomic.get_face_by_name(name).is_some() {
                atomic
            } else {
                db
            };
            let id = place(state, P0, name, source);
            let object = state.objects.get_mut(&id).expect("companion");
            object.entered_battlefield_turn = Some(before);
            object.summoning_sick = false;
            id
        })
        .collect();
    state.loop_detection = mode;
    (runner, charger, ids)
}

/// The Charger drive with `companions` attacking P1 beside it, a token entering attacking sent at
/// the first destination `entry` admits, and each optional effect of a source in `declined`
/// declined.
fn charger_beside_action(
    state: &GameState,
    charger: ObjectId,
    companions: &[ObjectId],
    entry: impl Fn(&AttackTarget) -> bool,
    declined: &[ObjectId],
) -> GameAction {
    match &state.waiting_for {
        WaitingFor::DeclareAttackers { player, .. } if *player == P0 => {
            GameAction::DeclareAttackers {
                attacks: std::iter::once(charger)
                    .chain(companions.iter().copied())
                    .map(|id| (id, AttackTarget::Player(P1)))
                    .collect(),
                bands: vec![],
            }
        }
        WaitingFor::EntryAttackTargetChoice { valid_targets, .. } => {
            GameAction::ChooseEntryAttackTarget {
                target: *valid_targets
                    .iter()
                    .find(|target| entry(target))
                    .expect("the entry destination"),
            }
        }
        WaitingFor::OptionalEffectChoice { source_id, .. } => GameAction::DecideOptionalEffect {
            accept: !declined.contains(source_id),
        },
        _ => charger_action(state, charger, true),
    }
}

fn at_p1(_combat: u32, target: &AttackTarget) -> bool {
    *target == AttackTarget::Player(P1)
}

/// [`charger_beside`] on `seats` seats played by hand, each combat a period ending at the
/// Charger's trigger, each token entering attacking in combat `n` sent at the first destination
/// `entry(n, _)` admits, with the optional effects of the companions named in `declines` declined.
fn charger_beside_hand(
    seats: u8,
    companions: &'static [&'static str],
    declines: &'static [&'static str],
    entry: fn(u32, &AttackTarget) -> bool,
) -> impl Fn(LoopDetectionMode) -> HandBoard {
    move |mode| {
        let (runner, charger, ids) = charger_beside(seats, companions, mode);
        let declined: Vec<ObjectId> = companions
            .iter()
            .zip(&ids)
            .filter(|(name, _)| declines.contains(name))
            .map(|(_, id)| *id)
            .collect();
        HandBoard {
            runner,
            step: Box::new(move |runner| {
                let combat = combats_begun(runner.state());
                let at = |target: &AttackTarget| entry(combat, target);
                let action = charger_beside_action(runner.state(), charger, &ids, at, &declined);
                runner.act(action).map(drop)
            }),
            window: charger_trigger_top,
            periods: Box::new(combats_begun),
        }
    }
}

/// The Charger's trigger-top frames of combats 2, 3 and 4 on a [`charger_beside`] board, each
/// token entering attacking in combat `n` sent at the first destination `entry(n, _)` admits.
fn charger_beside_frames(
    (mut runner, charger, ids): (GameRunner, ObjectId, Vec<ObjectId>),
    entry: fn(u32, &AttackTarget) -> bool,
) -> Vec<GameState> {
    let mut frames = Vec::new();
    for _ in 0..4000 {
        let state = runner.state();
        if charger_trigger_top(state) && combats_begun(state) == frames.len() as u32 + 2 {
            frames.push(state.clone());
            if frames.len() == 3 {
                return frames;
            }
        }
        let combat = combats_begun(state);
        let action = charger_beside_action(state, charger, &ids, |t| entry(combat, t), &[]);
        act(&mut runner, action);
    }
    panic!("the Charger drive did not reach combat 4's trigger");
}

fn frames_certify(frames: &[GameState]) -> bool {
    certify_object_growth_frames_for_tests([&frames[0], &frames[1], &frames[2]], &[], P0)
        .certifies()
}

/// CR 733.2a + CR 111.7: Geist of Saint Traft ("Whenever Geist of Saint Traft attacks, create a
/// 4/4 white Angel creature token with flying that's tapped and attacking. Exile that token at
/// end of combat."), Kari Zev, Skyship Raider ("Whenever Kari Zev attacks, create Ragavan, a
/// legendary 2/1 red Monkey creature token. Ragavan enters tapped and attacking. Exile that token
/// at end of combat.") and Mirror-Style Master ("…create a tapped and attacking token that's a
/// copy of that creature. Exile those tokens at end of combat.") beside the Umbra-wearing Charger
/// are offered while P1 survives a repetition, at the count the hand game makes.
#[test]
fn a_charger_period_beside_a_token_made_attacking_each_combat_is_offered_at_its_hand_count() {
    let cases: [(&str, &'static [&'static str], u32); 4] = [
        ("geist", &["Geist of Saint Traft"], 15),
        ("kari zev", &["Kari Zev, Skyship Raider"], 19),
        (
            "geist and kari zev",
            &["Geist of Saint Traft", "Kari Zev, Skyship Raider"],
            12,
        ),
        ("mirror-style master", &["Mirror-Style Master"], 13),
    ];
    for (case, companions, count) in cases {
        assert_counted_offer(
            case,
            &charger_beside_hand(2, companions, &[], at_p1),
            (count, count),
            HandStop::GameEnds,
        );
    }
}

/// CR 733.2a + CR 603.7c: Tilonalli's Summoner ("Whenever this creature attacks, you may pay
/// {X}{R}. If you do, create X 1/1 red Elemental creature tokens that are tapped and attacking.
/// At the beginning of the next end step, exile those tokens unless you have the city's
/// blessing.") with its payment declined makes nothing, and the Charger period beside it is
/// offered at the count the hand game makes.
#[test]
fn a_charger_period_beside_a_declined_tracked_set_delayed_trigger_is_offered_at_its_hand_count() {
    assert_counted_offer(
        "tilonalli's summoner declined",
        &charger_beside_hand(
            2,
            &["Tilonalli's Summoner"],
            &["Tilonalli's Summoner"],
            at_p1,
        ),
        (24, 24),
        HandStop::GameEnds,
    );
}

/// CR 508.4: Kari Zev's Ragavan ("Ragavan enters tapped and attacking.") may enter attacking P1,
/// P2 or P1's Jace Beleren. Sent at P1 each combat it is the token it replaces; sent at Jace or
/// at P2 in combat 4, it is not. Ragavan first reaches Jace in combat 4, after the last frame, so
/// each frame holds Jace at its printed 3 loyalty.
#[test]
fn a_token_made_attacking_a_different_destination_is_not_the_one_it_replaces() {
    let db = shared_card_db().expect("card db");
    let board = || {
        let (mut runner, charger, ids) =
            charger_beside(3, &["Kari Zev, Skyship Raider"], LoopDetectionMode::Off);
        let state = runner.state_mut();
        let jace = place(state, P1, "Jace Beleren", db);
        // CR 306.5b: Jace enters with its printed loyalty.
        let object = state.objects.get_mut(&jace).expect("Jace");
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 3);
        (runner, charger, ids)
    };
    assert!(frames_certify(&charger_beside_frames(board(), at_p1)));
    let switches: [fn(u32, &AttackTarget) -> bool; 2] = [
        |combat, target| match combat {
            4 => matches!(target, AttackTarget::Planeswalker(_)),
            _ => at_p1(combat, target),
        },
        |combat, target| match combat {
            4 => *target == AttackTarget::Player(P2),
            _ => at_p1(combat, target),
        },
    ];
    for switch in switches {
        let frames = charger_beside_frames(board(), switch);
        let last = &frames[2];
        assert!(
            last.combat.as_ref().is_some_and(|combat| combat
                .attackers
                .iter()
                .any(|attacker| last.objects[&attacker.object_id].is_token
                    && switch(4, &attacker.attack_target))),
            "reach: Ragavan attacks combat 4's destination"
        );
        assert!(!frames_certify(&frames));
    }
}

/// CR 508.4 + CR 120.3h: Kari Zev's Ragavan ("Ragavan enters tapped and attacking.") sent each
/// combat at P0's Invasion of Ikoria, which P1 protects (CR 310.9b), removes 2 of its 6 defense
/// counters, while the Charger and Kari Zev deal P1 8. From 12 at the offer, P1 survives one
/// repetition and reaches 0 in the second, as the Siege does, so the game ends (CR 104.2a) before
/// the Siege's CR 310.12b trigger resolves, and the period is offered for the 2 repetitions the
/// hand game makes.
#[test]
fn a_charger_period_beside_a_token_made_attacking_a_battle_each_combat_is_offered_at_its_hand_count(
) {
    let make = |mode| {
        let db = shared_card_db().expect("card db");
        let at_battle = |_: u32, target: &AttackTarget| matches!(target, AttackTarget::Battle(_));
        let mut board = charger_beside_hand(2, &["Kari Zev, Skyship Raider"], &[], at_battle)(mode);
        let state = board.runner.state_mut();
        state.players[1].life = 20;
        let siege = place(state, P0, "Invasion of Ikoria", db);
        let object = state.objects.get_mut(&siege).expect("Siege");
        // CR 310.4b + CR 310.12a: a Siege enters with its printed defense, protected by an opponent.
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Defense, 6);
        object.chosen_attributes.push(ChosenAttribute::Player(P1));
        board
    };
    let offers = assert_counted_offer("kari zev at a battle", &make, (2, 2), HandStop::GameEnds);
    let offered = &offers[0];
    let ragavan = offered
        .combat
        .as_ref()
        .expect("combat")
        .attackers
        .iter()
        .find(|attacker| offered.objects[&attacker.object_id].is_token)
        .expect("Ragavan attacking");
    let AttackTarget::Battle(siege) = ragavan.attack_target else {
        panic!("Ragavan attacks the Siege");
    };
    assert_eq!(
        offered.objects[&siege].counters(Reader::Outside)[&CounterType::Defense],
        4
    );
    assert_eq!(lives(offered), [20, 12]);
}

/// CR 702.116a + CR 733.2a: Dalek Squadron ("Myriad (Whenever this creature attacks, for each
/// opponent other than defending player, you may create a token copy that's tapped and attacking
/// that player or a planeswalker they control. Exile the tokens at end of combat.)") attacking P1
/// of four seats beside the Umbra-wearing Charger makes a copy attacking each of P2 and P3 every
/// combat. Each combat deals P1 10 and P2 and P3 3 each, so from 70, 21 and 21 all three leave
/// together, and the period is offered while they survive, at the count the hand game makes.
#[test]
fn myriad_copies_made_each_combat_on_four_seats_are_offered_at_the_hand_count() {
    let make = |mode| {
        let mut board = charger_beside_hand(4, &["Dalek Squadron"], &[], at_p1)(mode);
        for (seat, life) in [(1, 70), (2, 21), (3, 21)] {
            board.runner.state_mut().players[seat].life = life;
        }
        board
    };
    let offers = assert_counted_offer("dalek squadron", &make, (6, 6), HandStop::GameEnds);
    let offered = &offers[0];
    let mut copies: Vec<PlayerId> = offered
        .combat
        .as_ref()
        .expect("combat")
        .attackers
        .iter()
        .filter(|attacker| offered.objects[&attacker.object_id].is_token)
        .map(|attacker| attacker.defending_player)
        .collect();
    copies.sort();
    assert_eq!(copies, [P2, P3]);
    assert_eq!(lives(offered), [20, 60, 18, 18]);
}

/// CR 608.2c: Mirror-Style Master's "Exile those tokens at end of combat." names a tracked set
/// made each combat, compared as the set it replaces; a set holding another member, a rider
/// naming another set, and a rider that is not one-shot are not.
#[test]
fn a_tracked_set_of_tokens_made_each_combat_is_compared_as_the_set_it_replaces() {
    let board = charger_beside(2, &["Mirror-Style Master"], LoopDetectionMode::Off);
    let frames = charger_beside_frames(board, at_p1);
    assert!(frames_certify(&frames));
    let last = &frames[2];
    let charger = last
        .battlefield
        .iter()
        .copied()
        .find(|id| last.objects[id].name == "Hellkite Charger" && !last.objects[id].is_token)
        .expect("Hellkite Charger");

    let mut wider = frames.clone();
    for (_, members) in wider[2].tracked_object_sets.iter_mut() {
        members.push(charger);
    }
    assert!(!frames_certify(&wider));

    let mut stale = frames.clone();
    for trigger in stale[2].delayed_triggers.iter_mut() {
        if let Effect::ChangeZoneAll { target, .. } = &mut trigger.ability.effect {
            *target = engine::types::ability::TargetFilter::TrackedSet {
                id: engine::types::identifiers::TrackedSetId(1),
            };
        }
    }
    assert!(!frames_certify(&stale));

    let mut lasting = frames.clone();
    for trigger in lasting[2].delayed_triggers.iter_mut() {
        trigger.one_shot = false;
    }
    assert!(!frames_certify(&lasting));
}

/// Passes and answers, targeting Basking Broodscale and accepting its "may", until the next
/// priority after one more Eldrazi Spawn is made.
fn broodscale_repetition(runner: &mut GameRunner, broodscale: ObjectId) -> GameState {
    let spawns = |state: &GameState| {
        tokens(state, P0)
            .into_iter()
            .filter(|id| state.objects[id].name != "Food")
            .count()
    };
    let before = spawns(runner.state());
    for _ in 0..40 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::Priority { .. } if spawns(state) > before => return state.clone(),
            WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
            _ => answer(runner, &|action| {
                2 * names(&[broodscale])(action)
                    + i32::from(matches!(
                        action,
                        GameAction::DecideOptionalEffect { accept: true }
                    ))
            }),
        }
    }
    panic!("no Eldrazi Spawn was made");
}

/// CR 733.2a: Rosie Cotton of South Lane's "Whenever you create a token, put a +1/+1 counter on
/// target creature you control other than Rosie Cotton" on Basking Broodscale, whose "Whenever one
/// or more +1/+1 counters are put on this creature, you may create a 0/1 colorless Eldrazi Spawn
/// creature token" makes one Spawn a repetition, so its two pairs show the growth constant; pairs
/// making one Spawn and then two do not, and the grown Spawn's refusal stands.
#[test]
fn a_growth_not_shown_constant_keeps_its_grown_object_refusal() {
    let Some(db) = shared_card_db() else { return };
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let broodscale = sc.add_real_card(P0, "Basking Broodscale", Zone::Battlefield, db);
    let rosie = sc.add_real_card(P0, "Rosie Cotton of South Lane", Zone::Hand, db);
    for _ in 0..3 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let mut runner = sc.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Off;
    cast(&mut runner, rosie, vec![], CastPaymentMode::Auto);
    let [s1, s2, s3, s4] = [(); 4].map(|_| broodscale_repetition(&mut runner, broodscale));
    let constant = certify_object_growth_frames_for_tests([&s1, &s2, &s3], &[], P0);
    assert_eq!(
        constant,
        ObjectGrowthVerdict::FodderGrowth([vec![], vec![]]),
        "one Spawn a repetition"
    );
    let ObjectGrowthVerdict::FodderGrowth([first, _]) =
        certify_object_growth_frames_for_tests([&s1, &s2, &s4], &[], P0)
    else {
        panic!("a fodder verdict");
    };
    assert!(
        first.contains(&FodderCoverRefusal::GrownNotInert),
        "{first:?}"
    );
}

/// The offer at `state`, made after a token dealt damage, counts the opponents' life totals
/// together, and its take wins.
fn assert_marked_loop_wins_at_its_count(state: &GameState) {
    let left = lives(state)[1..].iter().sum::<i32>() as u32;
    assert_marked_loop_wins_at_its_repetitions(state, left);
}

/// The offer at `state`, made after a token dealt damage, is of `count` repetitions and wins.
fn assert_marked_loop_wins_at_its_repetitions(state: &GameState, count: u32) {
    assert!(
        tokens(state, P0)
            .iter()
            .any(|id| !state.objects[id].dealt_damage_kinds.is_empty()),
        "reach: a token dealt damage"
    );
    bounded_recorded_offer(state, count);
    assert!(matches!(
        taken(state, count).waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

/// Answers that aim at P1 where it may be aimed at, else at `creature`, and accept each "may".
fn aims_at_p1(creature: ObjectId) -> impl Fn(&GameAction) -> i32 {
    move |action| match action {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        } => 2,
        GameAction::DecideOptionalEffect { accept: true } => 1,
        _ => names(&[creature])(action),
    }
}

/// Four players at 20: P0 casts Scurry Oak ("Whenever one or more +1/+1 counters are put on this
/// creature, you may create a 1/1 green Squirrel creature token.") beside Ivy Lane Denizen
/// ("Whenever another green creature you control enters, put a +1/+1 counter on target creature.")
/// and `beside`, and plays on to an offer.
fn scurry_oak_offer(beside: &[&str], db: &CardDatabase) -> GameState {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let oak = scenario.add_real_card(P0, "Scurry Oak", Zone::Hand, db);
    for name in ["Ivy Lane Denizen", "Forest", "Forest", "Forest"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    for name in beside {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    cast(&mut runner, oak, vec![], CastPaymentMode::Auto);
    let score = aims_at_p1(oak);
    // The loop is one resolution chain, so a board that is not offered would never settle.
    for _ in 0..60 {
        match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
            _ => answer(&mut runner, &score),
        }
    }
    runner.state().clone()
}

/// CR 120.2b + CR 733.2a: Warstorm Surge ("Whenever a creature you control enters, it deals damage
/// equal to its power to any target.") has each Squirrel deal 1, so the loop is offered at the life
/// the three opponents have left and its take wins; without Surge nothing runs out.
#[test]
fn a_loop_whose_new_token_deals_damage_is_offered_at_the_opponents_life() {
    let Some(db) = shared_card_db() else { return };
    let offer = scurry_oak_offer(&["Warstorm Surge"], db);
    assert!(offer.players[1].life < 20, "reach: P1 was damaged");
    assert_marked_loop_wins_at_its_count(&offer);

    let plain = scurry_oak_offer(&[], db);
    assert_eq!(offer_of(&plain).1, IterationCount::Fixed(1000));
}

/// CR 120.2b + CR 707.2 + CR 733.2a: Kiki-Jiki, Mirror Breaker copies Goblin Chainwhirler ("When
/// this creature enters, it deals 1 damage to each opponent and each creature and planeswalker
/// they control.") and Intruder Alarm ("Whenever a creature enters, untap all creatures.") untaps
/// him: each copy deals P1 1, so the loop is offered at P1's life and the take wins.
#[test]
fn a_loop_whose_token_copy_deals_its_own_damage_is_offered_at_the_opponents_life() {
    let Some((mut runner, kiki, goblin)) = kiki_copy_board("Goblin Chainwhirler") else {
        return;
    };
    let db = shared_card_db().expect("loaded above");
    place(runner.state_mut(), P0, "Intruder Alarm", db);
    let score = kiki_score(kiki, goblin);
    for _ in 0..4 {
        kiki_activates(&mut runner, kiki, &score);
        if is_offer(runner.state()) {
            break;
        }
    }
    assert_marked_loop_wins_at_its_count(runner.state());
}

/// Presence of Gond ("Enchanted creature has "{T}: Create a 1/1 green Elf Warrior creature
/// token."") on Midnight Guard ("Whenever another creature enters, untap this creature.") beside
/// Warstorm Surge and `beside`, and the Guard.
fn gond_surge_board(
    beside: Option<&str>,
    mode: LoopDetectionMode,
    db: &CardDatabase,
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let guard = scenario.add_real_card(P0, "Midnight Guard", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Warstorm Surge", Zone::Battlefield, db);
    if let Some(name) = beside {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    let gond = place(runner.state_mut(), P0, "Presence of Gond", db);
    attach_to(runner.state_mut(), gond, guard);
    (runner, guard)
}

/// One Elf Warrior made, its damage aimed at P1.
fn gond_surge_cycle(runner: &mut GameRunner, guard: ObjectId) {
    let make = ability(runner.state(), guard, false);
    activate(runner, guard, make);
    settle(runner, &aims_at_p1(guard));
}

/// CR 120.2b + CR 733.2a: each Elf Warrior deals P1 1 through Warstorm Surge, so the loop is
/// offered at P1's life, beside Karakyk Guardian ("This creature has hexproof as long as it hasn't
/// dealt damage yet.") too: every Elf is marked alike.
#[test]
fn a_gond_loop_whose_elves_deal_damage_is_offered_at_the_opponents_life() {
    let Some(db) = shared_card_db() else { return };
    for beside in [None, Some("Karakyk Guardian")] {
        let (mut runner, guard) = gond_surge_board(beside, LoopDetectionMode::Interactive, db);
        for _ in 0..4 {
            gond_surge_cycle(&mut runner, guard);
            if is_offer(runner.state()) {
                break;
            }
        }
        assert_marked_loop_wins_at_its_count(runner.state());
    }
}

/// CR 120.2b + CR 733.2a: a Midnight Guard that comes to have dealt damage between two repetitions
/// is compared as a changed board only beside Karakyk Guardian, which reads such a mark.
#[test]
fn a_damage_mark_on_a_lasting_creature_refuses_the_loop_only_beside_its_reader() {
    let Some(db) = shared_card_db() else { return };
    let certify = |frames: &[GameState; 3]| {
        certify_object_growth_frames_for_tests([&frames[0], &frames[1], &frames[2]], &[], P0)
    };
    for (beside, first) in [
        (None, vec![]),
        (
            Some("Karakyk Guardian"),
            vec![FodderCoverRefusal::BoardCover],
        ),
    ] {
        let (mut runner, guard) = gond_surge_board(beside, LoopDetectionMode::Off, db);
        let mut frames = [(); 3].map(|_| {
            gond_surge_cycle(&mut runner, guard);
            runner.state().clone()
        });
        assert_eq!(
            certify(&frames),
            ObjectGrowthVerdict::FodderGrowth([vec![], vec![]]),
            "reach: {beside:?} unmarked"
        );
        let mark = frames[0].objects[&tokens(&frames[0], P0)[0]].dealt_damage_kinds;
        assert!(!mark.is_empty(), "reach: the Elf dealt damage");
        for frame in &mut frames[1..] {
            let guard = frame.objects.get_mut(&guard).expect("Midnight Guard");
            guard.dealt_damage_kinds = mark;
        }
        assert_eq!(
            certify(&frames),
            ObjectGrowthVerdict::FodderGrowth([first, vec![]]),
            "{beside:?}"
        );
    }
}

/// CR 120.2b + CR 733.2a: with Omniscience ("You may cast spells from your hand without paying
/// their mana costs.") and Cloudstone Curio ("Whenever a nonartifact permanent you control enters,
/// you may return another permanent you control that shares a permanent type with it to its owner's
/// hand."), each repetition casts a creature of power 6 and Goblin Instigator ("When this creature
/// enters, create a 1/1 red Goblin creature token."), each returning the other. Warstorm Surge
/// deals P1 6 + 1 + 1, so the loop is offered 24 times at 192 life. Karakyk Guardian reads
/// damage marks, but as a card cast each repetition it is on no compared board, so the count is
/// Craw Wurm's.
#[test]
fn a_damage_reader_the_loop_casts_each_time_is_offered_as_another_creature_is() {
    let Some(db) = shared_card_db() else { return };
    for big in ["Karakyk Guardian", "Craw Wurm"] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 200);
        let goblin = scenario.add_real_card(P0, "Goblin Instigator", Zone::Battlefield, db);
        let big = scenario.add_real_card(P0, big, Zone::Hand, db);
        for name in ["Omniscience", "Cloudstone Curio", "Warstorm Surge"] {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        for (spell, back) in [(big, goblin), (goblin, big)] {
            cast(&mut runner, spell, vec![], CastPaymentMode::Auto);
            curio_settle(&mut runner, back);
            assert_eq!(runner.state().objects[&back].zone, Zone::Hand, "reach");
        }
        assert_eq!(lives(runner.state()), [20, 192]);
        assert_marked_loop_wins_at_its_repetitions(runner.state(), 24);
    }
}

/// Plays on to an empty stack or an offer, aiming damage at P1 and returning only `back` to hand.
fn curio_settle(runner: &mut GameRunner, back: ObjectId) {
    for _ in 0..80 {
        let returned = runner.state().objects[&back].zone == Zone::Hand;
        let score = |action: &GameAction| match action {
            GameAction::DecideOptionalEffect { accept } => i32::from(*accept != returned),
            _ => aims_at_p1(back)(action),
        };
        match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } => return,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
            _ => answer(runner, &score),
        }
    }
    panic!("the drive did not settle");
}

/// P0 sacrifices its newest Boromir, Warden of the Tower, and plays on to an empty stack or an
/// offer, choosing the newest creature as its Ring-bearer (CR 701.54a).
fn sacrifice_newest_boromir(runner: &mut GameRunner) {
    let state = runner.state();
    let boromir = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].name == "Boromir, Warden of the Tower")
        .max()
        .expect("P0 has a Boromir");
    let index = ability(state, boromir, false);
    activate(runner, boromir, index);
    settle(runner, &|action| match action {
        GameAction::ChooseRingBearer { target } => target.0 as i32,
        _ => 0,
    });
}

/// CR 701.54c: Ratadrabik of Urborg, Boromir and Nazgûl loop on the Ring tempting P0, and beside
/// Frodo, Sauron's Bane's "that player loses the game if the Ring has tempted you four or more
/// times this game" the loop is refused, an engine limit and not a rules outcome: a count a live
/// ability reads is compared exactly, even past the last value that changes its answer.
#[test]
fn a_ring_temptation_count_a_live_ability_reads_is_not_set_aside() {
    let Some(db) = shared_card_db() else { return };
    for frodo in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 5],
        );
        for name in [
            "Ratadrabik of Urborg",
            "Boromir, Warden of the Tower",
            "Nazgûl",
        ] {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let frodo = frodo
            .then(|| scenario.add_real_card(P0, "Frodo, Sauron's Bane", Zone::Battlefield, db));
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
        runner.state_mut().loop_detection = LoopDetectionMode::Off;
        if let Some(frodo) = frodo {
            for text in ["is a Citizen", "is a Scout"] {
                let index = described(runner.state(), frodo, text).expect("Frodo's ability");
                activate(&mut runner, frodo, index);
                settle(&mut runner, &|_| 0);
            }
            // CR 205.1a: the new creature types replace the old ones.
            assert_eq!(
                runner.state().objects[&frodo].card_types.subtypes,
                ["Halfling", "Rogue"],
                "reach"
            );
        }
        for _ in 0..4 {
            sacrifice_newest_boromir(&mut runner);
        }
        assert_eq!(runner.state().ring_tempt_count.get(&P0), Some(&4), "reach");
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        for _ in 0..4 {
            if !is_offer(runner.state()) {
                sacrifice_newest_boromir(&mut runner);
            }
        }
        assert_eq!(is_offer(runner.state()), frodo.is_none());
        if frodo.is_some() {
            let verdicts = confirm_for_tests(runner.state());
            assert!(!verdicts.is_empty(), "reach: the trace names a span");
            for (span, verdict) in verdicts {
                assert!(
                    matches!(verdict, Err(OfferRefusal::Cover(_))),
                    "{span:?}: {verdict:?}"
                );
            }
        }
    }
}

/// CR 121.4 + CR 704.5b + CR 733.2a: Sensei's Divining Top ("{T}: Draw a card, then put this
/// artifact on top of its owner's library.") cast off the library under Bolas's Citadel gains more
/// from Aetherflux Reservoir each time and takes one card, so the loop is offered once for each
/// card left, and its take leaves P0 alive with none.
#[test]
fn a_draw_loop_that_gains_more_life_each_time_is_offered_as_often_as_its_library_allows() {
    let Some(db) = shared_card_db() else { return };
    let offered = [12, 30].map(|cards| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..cards {
            scenario.add_real_card(P0, "Island", Zone::Library, db);
        }
        let top = scenario.add_real_card(P0, "Sensei's Divining Top", Zone::Battlefield, db);
        for name in ["Aetherflux Reservoir", "Bolas's Citadel"] {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        while !is_offer(runner.state()) {
            let draw = described(runner.state(), top, "Draw a card").expect("the Top draws");
            activate(&mut runner, top, draw);
            settle(&mut runner, &|_| 0);
            cast(&mut runner, top, vec![], CastPaymentMode::Auto);
            settle(&mut runner, &|_| 0);
        }
        let state = runner.state();
        let library = state.players[0].library.len();
        assert_eq!(state.objects[&top].zone, Zone::Battlefield, "reach");
        assert_eq!(fixed(&offer_of(state).1), library as u32);

        take(&mut runner, library as u32);
        let state = runner.state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(state.players[0].library.len(), 0);
        library
    });
    assert_ne!(offered[0], offered[1], "reach: two library sizes");
}

/// CR 508.1c + CR 613.4c + CR 733.2a: Hellkite Charger's kth attack is declared at power 6 + k
/// beside Moraug, Fury of Akoum ("Each creature you control gets +1/+0 for each time it has
/// attacked this turn."), and Ensnaring Bridge ("Creatures with power greater than the number of
/// cards in your hand can't attack.") ends the loop where P1's life, kept by Platinum Emperion
/// ("Your life total can't change."), does not, so at the second combat it is offered 8 fewer
/// times than the cards in hand.
#[test]
fn a_growing_combat_loop_is_offered_until_ensnaring_bridge_stops_its_attacker() {
    let Some(db) = shared_card_db() else { return };
    for hand in [13, 15] {
        let others = ["Moraug, Fury of Akoum", "Ensnaring Bridge"];
        let (mut runner, charger) =
            charger_board(7, true, &others, LoopDetectionMode::Interactive, db);
        let state = runner.state_mut();
        let emperion = place(state, P1, "Platinum Emperion", db);
        state.objects.get_mut(&emperion).expect("placed").tapped = true;
        for _ in 0..hand {
            place_idle(state, Idle("Mountain", Zone::Hand, false), db);
        }
        let before = perf_counters::period_batch_counters();
        charger_until(
            &mut runner,
            charger,
            |_| true,
            |state| is_offer(state) || combats_begun(state) > 2,
        );
        assert_eq!(combats_begun(runner.state()), 2);
        assert_eq!(fixed(&offer_of(runner.state()).1), hand - 8);
        let batch = perf_counters::period_batch_counters().since(before);
        assert!(batch.performed > 0, "reach: {batch:?}");

        take(&mut runner, hand - 8);
        assert_eq!(combats_begun(runner.state()), hand - 6);
        charger_until(
            &mut runner,
            charger,
            |_| false,
            |state| matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }),
        );
        let state = runner.state();
        let WaitingFor::DeclareAttackers {
            valid_attacker_ids, ..
        } = &state.waiting_for
        else {
            unreachable!("charger_until stopped there");
        };
        assert_eq!(combats_begun(state), hand - 5, "reach: one more combat");
        let able: Vec<&str> = valid_attacker_ids
            .iter()
            .map(|id| state.objects[id].name.as_str())
            .collect();
        assert_eq!(able, ["Moraug, Fury of Akoum"]);
    }
}

/// CR 702.40a + CR 707.10c + CR 733.2a: each repetition sacrifices and recasts Lion's Eye Diamond
/// and escapes Grapeshot ("Grapeshot deals 1 damage to any target." with storm) under Underworld
/// Breach, and copies storm makes past the recorded ones keep P1 as their target, so the loop is
/// offered once the next repetition wins.
#[test]
fn a_storm_loop_whose_new_copies_keep_their_target_is_offered_when_it_wins() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let diamond = scenario.add_real_card(P0, "Lion's Eye Diamond", Zone::Battlefield, db);
    let shot = scenario.add_real_card(P0, "Grapeshot", Zone::Graveyard, db);
    for _ in 0..60 {
        scenario.add_real_card(P0, "Mountain", Zone::Graveyard, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let mut shots = 0;
    while !is_offer(runner.state()) {
        let state = runner.state();
        assert!(state.players[1].life > 0, "an offer before P1 dies");
        if state.players[0].mana_pool.total() >= 2 {
            shots += 1;
            cast(&mut runner, shot, vec![], CastPaymentMode::Auto);
        } else if state.objects[&diamond].zone == Zone::Battlefield {
            let make = ability(state, diamond, true);
            activate(&mut runner, diamond, make);
        } else {
            cast(&mut runner, diamond, vec![], CastPaymentMode::Auto);
        }
        storm_settle(&mut runner, &[diamond, shot]);
    }
    let left = runner.state().players[1].life;
    assert!(20 - left > shots, "reach: storm made copies");
    bounded_recorded_offer(runner.state(), 1);
    take(&mut runner, 1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
}

/// Plays on to an empty stack or an offer, making red mana, aiming at P1, leaving each copy's
/// target, and exiling nothing in `keep`.
fn storm_settle(runner: &mut GameRunner, keep: &[ObjectId]) {
    let score = |action: &GameAction| match action {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        } => 1,
        _ => chooses_color(ManaType::Red)(action),
    };
    for _ in 0..200 {
        match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } | WaitingFor::GameOver { .. } => return,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
            WaitingFor::CopyRetarget { .. } => act(runner, GameAction::KeepAllCopyTargets),
            WaitingFor::PayCost { choices, count, .. } => {
                let exiled = choices.iter().copied().filter(|id| !keep.contains(id));
                let cards = exiled.take(*count).collect();
                act(runner, GameAction::SelectCards { cards });
            }
            _ => answer(runner, &score),
        }
    }
    panic!("the drive did not settle");
}

/// CR 120.3a + CR 733.2a: Scourge of Valkas ("Whenever this creature or another Dragon you control
/// enters, it deals X damage to any target, where X is the number of Dragons you control.") beside
/// Maskwood Nexus ("Creatures you control are every creature type.") has the kth Elf Warrior of
/// Presence of Gond on Midnight Guard deal 2 + k. P1 at 200 dies to the eighteenth, so after the
/// first the loop is offered 17 times.
#[test]
fn a_loop_whose_tokens_deal_more_each_time_is_offered_at_the_one_that_wins() {
    let Some(db) = shared_card_db() else { return };
    let board = |mode| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 200);
        let guard = scenario.add_real_card(P0, "Midnight Guard", Zone::Battlefield, db);
        for name in ["Scourge of Valkas", "Maskwood Nexus"] {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
        runner.state_mut().loop_detection = mode;
        let gond = place(runner.state_mut(), P0, "Presence of Gond", db);
        attach_to(runner.state_mut(), gond, guard);
        (runner, guard)
    };
    let (mut by_hand, guard) = board(LoopDetectionMode::Off);
    let after = [(); 2].map(|_| {
        gond_surge_cycle(&mut by_hand, guard);
        by_hand.state().players[1].life
    });
    assert_eq!(after, [197, 193], "reach: 3, then 4");

    let (mut runner, guard) = board(LoopDetectionMode::Interactive);
    gond_surge_cycle(&mut runner, guard);
    assert_marked_loop_wins_at_its_repetitions(runner.state(), 17);
}

/// CR 700.5 + CR 733.2a: Kiki-Jiki, Mirror Breaker copies Fanatic of Mogis ("When this creature
/// enters, it deals damage to each opponent equal to your devotion to red.") and Intruder Alarm
/// untaps him: each copy adds one {R}, so the copies deal 5, 6, 7 and so on. After the second, P1
/// has 189 of 200 left, which copies dealing 7 through 20 take exactly, so the count is 14.
#[test]
fn a_loop_whose_copies_deal_more_each_time_is_offered_at_the_one_that_wins() {
    let Some((mut runner, kiki, fanatic)) = kiki_copy_board("Fanatic of Mogis") else {
        return;
    };
    let db = shared_card_db().expect("loaded above");
    place(runner.state_mut(), P0, "Intruder Alarm", db);
    runner.state_mut().players[1].life = 200;
    let score = kiki_score(kiki, fanatic);
    for left in [195, 189] {
        kiki_activates(&mut runner, kiki, &score);
        assert_eq!(runner.state().players[1].life, left, "reach");
    }
    assert_marked_loop_wins_at_its_repetitions(runner.state(), 14);
}

/// Ghostly Flicker's board at its offer beside `beside`: five Islands pay for each Flicker on
/// Archaeomancer and Peregrine Drake ("When this creature enters, untap up to five lands."), so a
/// repetition floats two more {U}.
struct FlickerDrake {
    runner: GameRunner,
    islands: [ObjectId; 5],
    flicker: ObjectId,
    /// The repetitions the drive to the offer performed.
    performed: u64,
}

impl FlickerDrake {
    fn offered(beside: &[&str]) -> Self {
        Self::offered_after(None, beside)
    }

    /// [`Self::offered`], once `earlier` is cast this turn with the mana the permanents of `beside`
    /// make.
    fn offered_after(earlier: Option<&str>, beside: &[&str]) -> Self {
        let db = shared_card_db().expect("the checked-in fixture holds the board");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let islands = [(); 5].map(|_| scenario.add_real_card(P0, "Island", Zone::Battlefield, db));
        for name in ["Archaeomancer", "Peregrine Drake"].iter().chain(beside) {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let flicker = scenario.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db);
        let earlier = earlier.map(|name| scenario.add_real_card(P0, name, Zone::Hand, db));
        for _ in 0..90 {
            scenario.add_real_card(P0, "Swamp", Zone::Library, db);
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let mut board = Self {
            runner,
            islands,
            flicker,
            performed: 0,
        };
        if let Some(spell) = earlier {
            let state = board.runner.state();
            let sources: Vec<ObjectId> = state
                .battlefield
                .iter()
                .copied()
                .filter(|id| beside.contains(&state.objects[id].name.as_str()))
                .collect();
            for source in sources {
                let make = ability(board.runner.state(), source, true);
                activate(&mut board.runner, source, make);
            }
            cast(&mut board.runner, spell, vec![], CastPaymentMode::Auto);
            board.resolve_flicker();
            assert_eq!(
                board.runner.state().objects[&spell].zone,
                Zone::Graveyard,
                "reach: the earlier spell resolved"
            );
        }
        let before = perf_counters::period_batch_counters();
        for _ in 0..6 {
            board.cycle();
            if is_offer(board.runner.state()) {
                board.performed = perf_counters::period_batch_counters()
                    .since(before)
                    .performed;
                return board;
            }
        }
        panic!("no offer: {:?}", latest_verdict(board.runner.state()));
    }

    fn cycle(&mut self) {
        self.cast_flicker();
        self.resolve_flicker();
    }

    fn creatures(&self) -> [ObjectId; 2] {
        ["Archaeomancer", "Peregrine Drake"].map(|name| on_battlefield(self.runner.state(), name))
    }

    fn cast_flicker(&mut self) {
        for island in self.islands {
            let make = ability(self.runner.state(), island, true);
            activate(&mut self.runner, island, make);
        }
        let targets = self.creatures().to_vec();
        let flicker = self.flicker;
        cast(&mut self.runner, flicker, targets, CastPaymentMode::Auto);
        let score = self.score();
        while !matches!(
            self.runner.state().waiting_for,
            WaitingFor::Priority { .. } | WaitingFor::LoopShortcut { .. }
        ) {
            answer(&mut self.runner, &score);
        }
    }

    fn resolve_flicker(&mut self) {
        let score = self.score();
        settle(&mut self.runner, &score);
    }

    /// Flicker's targets, and Flicker for Archaeomancer's trigger, before Drake's Islands.
    fn score(&self) -> impl Fn(&GameAction) -> i32 {
        let ([arch, drake], islands) = (self.creatures(), self.islands);
        let first = [arch, drake, self.flicker];
        move |action| 2 * names(&first)(action) + names(&islands)(action)
    }

    fn count(&self) -> IterationCount {
        offer_of(self.runner.state()).1
    }

    /// The board after `cycles` more cycles are played by hand once the offer is declined, each
    /// ending where the offer stands: a Flicker just cast, or resolved.
    fn by_hand(&self, cycles: u32) -> GameState {
        let mut hand = Self {
            runner: GameRunner::from_state(self.runner.state().clone()),
            ..*self
        };
        act(&mut hand.runner, GameAction::DeclineShortcut);
        hand.runner.state_mut().loop_detection = LoopDetectionMode::Off;
        for _ in 0..cycles {
            if hand.runner.state().objects[&hand.flicker].zone == Zone::Stack {
                hand.resolve_flicker();
                hand.cast_flicker();
            } else {
                hand.cycle();
            }
        }
        hand.runner.state().clone()
    }
}

/// CR 402.2 + CR 305.2 + CR 733.2a: Reliquary Tower ("You have no maximum hand size.") reads
/// nothing a Ghostly Flicker loop grows, and Exploration ("You may play an additional land on each
/// of your turns.") only the lands played, so the loop is offered as often beside each as without
/// it, and the offer performs no repetition.
#[test]
fn a_loop_beside_a_permanent_that_reads_nothing_it_grows_is_offered_without_performing_it() {
    let alone = FlickerDrake::offered(&[]);
    assert_eq!(alone.performed, 0);
    for beside in ["Reliquary Tower", "Exploration"] {
        let board = FlickerDrake::offered(&[beside]);
        assert_eq!(
            (board.performed, board.count()),
            (0, alone.count()),
            "{beside}"
        );
    }
}

/// CR 611.2 + CR 305.2a + CR 733.2a: Explore ("You may play an additional land this turn.") cast
/// earlier in the turn reads only the lands played, so the loop is offered as often as without it,
/// the offer performs no repetition, and a take leaves what play by hand leaves.
#[test]
fn a_loop_after_an_additional_land_play_was_granted_is_offered_without_performing_it() {
    let elves = &["Llanowar Elves", "Llanowar Elves"];
    let alone = FlickerDrake::offered(elves);
    let board = FlickerDrake::offered_after(Some("Explore"), elves);
    assert!(
        !board.runner.state().transient_continuous_effects.is_empty(),
        "reach: the granted land play is live at the offer"
    );
    assert_eq!((board.performed, board.count()), (0, alone.count()));
    assert_eq!(
        crate::loop_period_remade_token_source::differing_fields(
            &taken(board.runner.state(), 3),
            &board.by_hand(3)
        ),
        std::collections::BTreeSet::new()
    );
}

/// CR 603.2d + CR 733.2a: Panharmonicon ("If an artifact or creature entering causes a triggered
/// ability of a permanent you control to trigger, that ability triggers an additional time.")
/// makes Archaeomancer's and Peregrine Drake's abilities trigger twice. The second Archaeomancer
/// trigger can target only the same Flicker and the second Drake trigger finds the Islands
/// untapped, so a repetition still floats two more {U}: the count is the undoubled loop's, and a
/// take leaves what its repetitions played by hand leave. Welcoming Vampire's "This ability
/// triggers only once each turn." is spent before the offer, so no repetition draws a card. Elesh
/// Norn, Mother of Machines doubles the same triggers ("If a permanent entering causes a triggered
/// ability of a permanent you control to trigger, that ability triggers an additional time.").
#[test]
fn a_loop_beside_panharmonicon_is_offered_and_taken_as_its_doubled_triggers_leave_it() {
    let alone = FlickerDrake::offered(&[]).count();
    for beside in [
        &["Panharmonicon"][..],
        &["Panharmonicon", "Welcoming Vampire"],
        &["Elesh Norn, Mother of Machines"],
    ] {
        let board = FlickerDrake::offered(beside);
        assert_eq!((board.performed, board.count()), (0, alone.clone()));
        let offered = &board.runner.state().players[0];
        let taken = taken(board.runner.state(), 3);
        assert_eq!(
            (
                taken.players[0].mana_pool.total(),
                taken.players[0].library.len()
            ),
            (offered.mana_pool.total() + 6, offered.library.len()),
            "{beside:?}"
        );
        assert_eq!(
            crate::loop_period_remade_token_source::differing_fields(&taken, &board.by_hand(3)),
            std::collections::BTreeSet::new(),
            "{beside:?}"
        );
    }
}
