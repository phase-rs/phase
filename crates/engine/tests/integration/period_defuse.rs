//! CR 732.2b: the performability authority, read on frames each row reaches through `apply`
//! after a responder shortens a proposed loop at place 0 and answers it.

use std::path::Path;

use engine::ai_support::{
    legal_actions, legal_actions_for_viewer, period_performability, recorded_answer,
    shortened_priority_state, zero_place, zero_place_shorten, DefuseBudget, Performability,
    PeriodVerdict, ZeroPlaceStop,
};
use engine::analysis::loop_check::ShortcutResponse;
use engine::game::engine::apply;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, GameState, LoopDetectionMode, ManaChoice, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;
use PeriodVerdict::{Cannot, Performs, Unproven};

fn plant(state: &mut GameState, name: &str, owner: PlayerId, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("integration fixture");
    let face = db
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("fixture lacks {name}"));
    let id = engine::game::deck_loading::create_object_from_card_face(state, face, owner);
    engine::game::zones::move_to_zone(state, id, zone, &mut Vec::new());
    state.layers_dirty = engine::types::game_state::LayersDirty::full();
    id
}

fn has_priority(state: &GameState, player: PlayerId) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player: p } if p == player)
}

fn at_empty_stack(state: &GameState) -> bool {
    state.stack.is_empty() && has_priority(state, P0)
}

fn target_of(action: &GameAction) -> Option<ObjectId> {
    match action {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        } => Some(*id),
        GameAction::SelectTargets { targets } => match targets.as_slice() {
            [TargetRef::Object(id)] => Some(*id),
            _ => None,
        },
        _ => None,
    }
}

const SWORDS: [(&str, Zone); 2] = [
    ("Swords to Plowshares", Zone::Hand),
    ("Plains", Zone::Battlefield),
];

const SHORTEN_0: GameAction = GameAction::RespondToShortcut {
    response: ShortcutResponse::Shorten { at_iteration: 0 },
};

/// How a board's loop answers its controller's prompts: the copy loop's beats for Kiki-Jiki, else
/// none (the Familiar loop needs no answer between its plays).
#[derive(Clone, Copy)]
enum Loop {
    Familiar,
    Kiki(ObjectId),
}

impl Loop {
    /// Passes at priority and answers any other prompt as the period recorded it, until `stop`.
    fn settle(self, mut state: GameState, stop: impl Fn(&GameState) -> bool) -> GameState {
        for _ in 0..120 {
            if stop(&state) {
                return state;
            }
            let player = state.waiting_for.acting_player().expect("a player acts");
            match self {
                Loop::Kiki(kiki) if !matches!(state.waiting_for, WaitingFor::Priority { .. }) => {
                    copy_beat(&mut state, kiki, false, false);
                }
                Loop::Familiar | Loop::Kiki(_) => {
                    apply(&mut state, player, GameAction::PassPriority).expect("a pass");
                }
            }
        }
        panic!("no settle: {:?}", state.waiting_for);
    }
}

/// P0 declares the offer's count: the responder window.
fn declare(mut state: GameState) -> GameState {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("no offer: {:?}", state.waiting_for);
    };
    let count = schema.iteration_count.clone();
    apply(
        &mut state,
        P0,
        GameAction::DeclareShortcut {
            count,
            template: None,
        },
    )
    .expect("declare");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ));
    state
}

/// The responder window and the frames after P1 shortens at place 0 and casts `spell` at `target`:
/// P1's priority right after the cast, F′ (P0's first priority) and S (P0's first priority with
/// an empty stack).
struct Answered {
    window: GameState,
    postcast: GameState,
    f: GameState,
    s: GameState,
}

fn answered(base: &GameState, how: Loop, spell: &str, land: &str, target: ObjectId) -> Answered {
    let mut planted = base.clone();
    let card = plant(&mut planted, spell, P1, Zone::Hand);
    plant(&mut planted, land, P1, Zone::Battlefield);
    cast_at(declare(planted), how, card, target)
}

/// From the responder `window`, P1 shortens at place 0 and casts `card` at `target`.
fn cast_at(window: GameState, how: Loop, card: ObjectId, target: ObjectId) -> Answered {
    let mut state = window.clone();
    apply(&mut state, P1, SHORTEN_0).expect("shorten at place 0");
    let card_id = state.objects[&card].card_id;
    apply(
        &mut state,
        P1,
        GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("cast the answer");
    if !has_priority(&state, P1) {
        let pick = legal_actions(&state)
            .into_iter()
            .find(|action| target_of(action) == Some(target))
            .expect("the target is offered");
        apply(&mut state, P1, pick).expect("target");
    }
    assert!(has_priority(&state, P1), "{:?}", state.waiting_for);
    let f = how.settle(state.clone(), |s| has_priority(s, P0));
    let s = how.settle(f.clone(), at_empty_stack);
    Answered {
        window,
        postcast: state,
        f,
        s,
    }
}

/// The responder window and S_ctrl: P1, holding `answer`, shortens at place 0 and answers
/// nothing, settled to P0's empty-stack priority.
fn s_ctrl(base: &GameState, how: Loop, answer: &[(&str, Zone)]) -> (GameState, GameState) {
    let mut planted = base.clone();
    for (name, zone) in answer {
        plant(&mut planted, name, P1, *zone);
    }
    let window = declare(planted);
    let place = shortened_priority_state(&window, P1, &SHORTEN_0).expect("place 0");
    let ctrl = how.settle(place, at_empty_stack);
    (window, ctrl)
}

fn judged(window: &GameState, frame: &GameState, trials: usize) -> (Performability, usize) {
    let mut budget = DefuseBudget::new(trials);
    let read = period_performability(window, frame, &mut budget).expect("a responder window");
    (read, budget.spent())
}

fn verdict(window: &GameState, frame: &GameState) -> PeriodVerdict {
    judged(window, frame, 128).0.verdict
}

/// F′ and S, each a P0 priority, read by the authority.
fn f_and_s(a: &Answered) -> (PeriodVerdict, PeriodVerdict) {
    assert!(has_priority(&a.f, P0), "{:?}", a.f.waiting_for);
    assert!(at_empty_stack(&a.s), "{:?}", a.s.waiting_for);
    (verdict(&a.window, &a.f), verdict(&a.window, &a.s))
}

fn ctrl_verdict(base: &GameState, how: Loop, answer: &[(&str, Zone)]) -> PeriodVerdict {
    let (window, ctrl) = s_ctrl(base, how, answer);
    assert!(at_empty_stack(&ctrl), "{:?}", ctrl.waiting_for);
    verdict(&window, &ctrl)
}

// ------------------------------------------------------------------ Kiki-Jiki boards

const KIKI: &str = "Kiki-Jiki, Mirror Breaker";
const PESTERMITE: &str = "Pestermite";

fn is_pestermite(state: &GameState, id: ObjectId) -> bool {
    state
        .objects
        .get(&id)
        .is_some_and(|object| object.name == PESTERMITE)
}

/// One beat of the copy loop for P0: at P0's priority with `act`, activate a copier (Kiki-Jiki
/// first, else, unless `kiki_only`, a Pestermite's granted ability); a copy target is the nontoken
/// Pestermite, else a token one; Pestermite's "you may" is accepted and its untap mode targets a
/// tapped copier.
fn copy_beat(state: &mut GameState, kiki: ObjectId, act: bool, kiki_only: bool) {
    let who = state.waiting_for.acting_player().expect("a player acts");
    let actions = legal_actions_for_viewer(state, who).0;
    let activates = |action: &&GameAction, wanted: &dyn Fn(ObjectId) -> bool| matches!(action, GameAction::ActivateAbility { source_id, .. } if wanted(*source_id));
    let chosen = if let WaitingFor::Priority { player } = state.waiting_for {
        let activate = (player == P0 && act && (!kiki_only || state.stack.is_empty()))
            .then(|| {
                (actions.iter().find(|a| activates(a, &|id| id == kiki))).or_else(|| {
                    (actions.iter())
                        .find(|a| !kiki_only && activates(a, &|id| is_pestermite(state, id)))
                })
            })
            .flatten();
        activate.or_else(|| {
            actions
                .iter()
                .find(|a| matches!(a, GameAction::PassPriority))
        })
    } else {
        let targets: Vec<ObjectId> = actions.iter().filter_map(target_of).collect();
        let copier_tapped = |id: ObjectId| {
            state
                .objects
                .get(&id)
                .is_some_and(|object| object.tapped && (id == kiki || object.name == PESTERMITE))
        };
        let untap = targets.iter().copied().find(|id| copier_tapped(*id));
        let copy = (targets.iter().copied())
            .find(|id| is_pestermite(state, *id) && !state.objects[id].is_token)
            .or_else(|| targets.iter().copied().find(|id| is_pestermite(state, *id)));
        let all_pestermite =
            !targets.is_empty() && targets.iter().all(|id| is_pestermite(state, *id));
        (actions.iter())
            .find(|a| !all_pestermite && untap.is_some() && target_of(a) == untap)
            .or_else(|| {
                actions
                    .iter()
                    .find(|a| copy.is_some() && target_of(a) == copy)
            })
            .or_else(|| {
                (actions.iter())
                    .find(|a| matches!(a, GameAction::DecideOptionalEffect { accept: true }))
            })
            .or_else(|| {
                (actions.iter()).find(|a| matches!(a, GameAction::ChooseBranch { index: 1 }))
            })
            .or_else(|| actions.first())
    }
    .cloned()
    .expect("an answer");
    let actor = engine::game::turn_control::authorized_submitter_for_player(state, who);
    apply(state, actor, chosen).expect("a beat");
}

/// Kiki-Jiki and Pestermite on P0's battlefield, with `extra` and, when `twin`, Splinter Twin on
/// Pestermite, driven to the copy loop's offer.
fn kiki_offer(twin: bool, extra: &[&str]) -> (GameState, ObjectId, ObjectId) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, KIKI, Zone::Battlefield, db);
    let pestermite = scenario.add_real_card(P0, PESTERMITE, Zone::Battlefield, db);
    for name in extra {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.loop_detection = LoopDetectionMode::Interactive;
    if twin {
        let aura = plant(state, "Splinter Twin", P0, Zone::Battlefield);
        engine::game::effects::attach::attach_to(state, aura, pestermite);
    }
    let mut state = runner.state().clone();
    for _ in 0..400 {
        if matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }) {
            return (state, kiki, pestermite);
        }
        copy_beat(&mut state, kiki, true, true);
    }
    panic!("no offer: {:?}", state.waiting_for);
}

struct KikiRow {
    ctrl: PeriodVerdict,
    f: PeriodVerdict,
    s: PeriodVerdict,
    answered: Answered,
    trials_s: usize,
}

fn kiki_row(twin: bool, extra: &[&str], at_pestermite: bool) -> KikiRow {
    let (base, kiki, pestermite) = kiki_offer(twin, extra);
    let how = Loop::Kiki(kiki);
    let target = if at_pestermite { pestermite } else { kiki };
    let answered = answered(&base, how, "Swords to Plowshares", "Plains", target);
    let (f, s) = f_and_s(&answered);
    KikiRow {
        ctrl: ctrl_verdict(&base, how, &SWORDS),
        f,
        s,
        trials_s: judged(&answered.window, &answered.s, 128).1,
        answered,
    }
}

/// Swords to Plowshares on Kiki-Jiki: Pestermite alone cannot copy, so the loop is defused.
#[test]
fn k1_exiling_the_only_copier_defuses_the_copy_loop() {
    let row = kiki_row(false, &[], false);
    assert_eq!(row.ctrl, Performs);
    assert_eq!((row.f, row.s), (Cannot, Cannot));
}

/// CR 117.3c: P1's priority right after its answer is cast is no frame of the proposer's.
#[test]
fn np_k1_a_responders_priority_is_unproven() {
    let row = kiki_row(false, &[], false);
    assert_eq!(row.f, Cannot);
    assert!(has_priority(&row.answered.postcast, P1));
    assert_eq!(
        verdict(&row.answered.window, &row.answered.postcast),
        Unproven
    );
}

/// Splinter Twin's granted "{T}: Create a token that's a copy of this creature" fills Kiki-Jiki's
/// role.
#[test]
fn k2_a_granted_copy_ability_fills_the_exiled_copier() {
    let row = kiki_row(true, &[], false);
    assert_eq!((row.f, row.s), (Performs, Performs));
    assert!(row.trials_s > 1, "{}", row.trials_s);
}

#[test]
fn k3_exiling_pestermite_under_twin_is_no_defuse() {
    let row = kiki_row(true, &[], true);
    assert_eq!(row.ctrl, Performs);
    assert_ne!(row.s, Cannot);
}

#[test]
fn k4_exiling_pestermite_is_no_defuse() {
    let row = kiki_row(false, &[], true);
    assert_eq!(row.ctrl, Performs);
    assert_ne!(row.s, Cannot);
}

/// Deceiver Exarch, Zealous Conscripts and Ghired, Mirror of the Wilds beside the loop: none of
/// those answers is read as a defuse.
#[test]
fn a1_a2_a3_a_second_copier_or_untapper_is_no_defuse() {
    for (extra, at_pestermite) in [
        ("Deceiver Exarch", true),
        ("Zealous Conscripts", false),
        ("Ghired, Mirror of the Wilds", false),
    ] {
        let row = kiki_row(false, &[extra], at_pestermite);
        assert_eq!(row.ctrl, Performs, "{extra}");
        assert!(row.f != Cannot || row.s != Cannot, "{extra}");
    }
}

/// Passes at priority and applies `recorded_answer` at each of P0's prompts, until `stop`;
/// returns each prompt with its answer.
fn by_record(
    window: &GameState,
    state: &mut GameState,
    stop: impl Fn(&GameState) -> bool,
) -> Vec<(WaitingFor, GameAction)> {
    let mut answered = Vec::new();
    for _ in 0..120 {
        if stop(state) {
            return answered;
        }
        let player = state.waiting_for.acting_player().expect("a player acts");
        let action = if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            GameAction::PassPriority
        } else {
            assert_eq!(player, P0, "{:?}", state.waiting_for);
            let action = recorded_answer(window, state).expect("a recorded answer");
            answered.push((state.waiting_for.clone(), action.clone()));
            action
        };
        let actor = engine::game::turn_control::authorized_submitter_for_player(state, player);
        apply(state, actor, action).expect("a step");
    }
    panic!("no stop: {:?}", state.waiting_for);
}

/// CR 732.2a + CR 603.3d: the proposer's recorded answers at the copy loop's prompts. Pestermite's
/// "When this creature enters, you may tap or untap target permanent." is accepted with its untap
/// branch; Kiki-Jiki's copy targets the nontoken Pestermite, and the new token's trigger targets
/// Kiki-Jiki, the answer recorded for that trigger rather than the activation's.
#[test]
fn ra_recorded_answers_answer_their_own_prompts() {
    let (mut base, kiki, pestermite) = kiki_offer(false, &[]);
    for (name, zone) in SWORDS {
        plant(&mut base, name, P1, zone);
    }
    let window = declare(base);
    let mut state = shortened_priority_state(&window, P1, &SHORTEN_0).expect("place 0");
    let answered = by_record(&window, &mut state, at_empty_stack);
    let [(WaitingFor::OptionalEffectChoice { .. }, may), (WaitingFor::ChooseOneOfBranch { branches, .. }, GameAction::ChooseBranch { index })] =
        answered.as_slice()
    else {
        panic!("{answered:?}");
    };
    assert_eq!(*may, GameAction::DecideOptionalEffect { accept: true });
    assert_eq!(branches[*index].description.as_deref(), Some("untap"));
    assert!(!state.objects[&kiki].tapped);

    apply(
        &mut state,
        P0,
        GameAction::ActivateAbility {
            source_id: kiki,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("activate Kiki-Jiki");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    let copy = recorded_answer(&window, &state).expect("the copy target");
    assert_eq!(target_of(&copy), Some(pestermite));
    apply(&mut state, P0, copy).expect("target Pestermite");
    by_record(&window, &mut state, |state| {
        matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. })
    });
    let untap = recorded_answer(&window, &state).expect("the trigger's target");
    assert_eq!(target_of(&untap), Some(kiki));
}

// ------------------------------------------------------------------ the Familiar dump

const FEEDER: ObjectId = ObjectId(5);
const SAMWISE: ObjectId = ObjectId(13);
const FAMILIAR: ObjectId = ObjectId(15);

/// The Familiar dump at P0's offer, with `extra` planted for P0.
fn familiar(extra: &[(&str, Zone)]) -> GameState {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/familiar_relic_turn5_2p.json.gz");
    let mut state = crate::committed_dump_walk::restore_committed(&path).expect("the dump");
    assert!(matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }));
    for (name, zone) in extra {
        plant(&mut state, name, P0, *zone);
    }
    state
}

fn swords_at(base: &GameState, target: ObjectId) -> Answered {
    answered(
        base,
        Loop::Familiar,
        "Swords to Plowshares",
        "Plains",
        target,
    )
}

fn bolt_samwise(p1_life: i32) -> (GameState, Answered) {
    let mut base = familiar(&[]);
    base.players[1].life = p1_life;
    let a = answered(&base, Loop::Familiar, "Lightning Bolt", "Mountain", SAMWISE);
    (base, a)
}

#[test]
fn r1_a_second_carrion_feeder_fills_the_exiled_one() {
    let a = swords_at(&familiar(&[("Carrion Feeder", Zone::Battlefield)]), FEEDER);
    assert_eq!(f_and_s(&a), (Cannot, Performs));
    assert_eq!(judged(&a.window, &a.s, 1).0.verdict, Unproven);
}

#[test]
fn r2_a_graveyard_familiar_fills_the_exiled_one() {
    let base = familiar(&[("Cauldron Familiar", Zone::Graveyard)]);
    assert_eq!(ctrl_verdict(&base, Loop::Familiar, &[]), Performs);
    assert_ne!(f_and_s(&swords_at(&base, FAMILIAR)).1, Cannot);
}

#[test]
fn r3_a_second_feeder_with_heaped_harvest_performs() {
    let base = familiar(&[
        ("Carrion Feeder", Zone::Battlefield),
        ("Heaped Harvest", Zone::Battlefield),
    ]);
    assert_eq!(f_and_s(&swords_at(&base, FEEDER)).1, Performs);
}

#[test]
fn r4a_exiling_the_only_outlet_defuses_the_loop() {
    let base = familiar(&[]);
    assert_eq!(ctrl_verdict(&base, Loop::Familiar, &[]), Performs);
    let a = swords_at(&base, FEEDER);
    assert_eq!(f_and_s(&a), (Cannot, Cannot));
    assert!(has_priority(&a.postcast, P1));
    assert_eq!(verdict(&a.window, &a.postcast), Unproven);
}

/// Viscera Seer, Yawgmoth, Thran Physician and Ashnod's Altar each sacrifice the Familiar in the
/// exiled Feeder's place.
#[test]
fn r5_r6_r8_another_sacrifice_outlet_is_no_defuse() {
    for outlet in [
        "Viscera Seer",
        "Yawgmoth, Thran Physician",
        "Ashnod's Altar",
    ] {
        let (f, s) = f_and_s(&swords_at(
            &familiar(&[(outlet, Zone::Battlefield)]),
            FEEDER,
        ));
        assert_eq!(f, Cannot, "{outlet}");
        assert_ne!(s, Cannot, "{outlet}");
    }
}

/// Witch's Oven's Food is minted in the period: its cost stop is no defuse and not a proof.
#[test]
fn r7_a_minted_food_leaves_the_oven_unproven() {
    let a = swords_at(&familiar(&[("Witch's Oven", Zone::Battlefield)]), FEEDER);
    assert_eq!(f_and_s(&a).1, Unproven);
    assert!(judged(&a.window, &a.s, 128).1 > 1);
}

/// The only Familiar exiled: the stop is Carrion Feeder's sacrifice cost answer, and a stop
/// settled by passes is read like any frame.
#[test]
fn r9_exiling_the_only_familiar_defuses_the_loop() {
    let a = swords_at(&familiar(&[]), FAMILIAR);
    assert_eq!(f_and_s(&a), (Cannot, Cannot));
    let stops = judged(&a.window, &a.f, 128).0.stops;
    assert!(!stops.is_empty());
    let settled: Vec<PeriodVerdict> = (stops.into_iter())
        .filter(|stop| matches!(stop.waiting_for, WaitingFor::Priority { .. }))
        .map(|stop| verdict(&a.window, &Loop::Familiar.settle(stop, at_empty_stack)))
        .collect();
    assert!(settled.iter().any(|v| *v != Cannot), "{settled:?}");
}

#[test]
fn b12_bolting_samwise_defuses_the_loop() {
    let (_, a) = bolt_samwise(12);
    assert_eq!(f_and_s(&a), (Cannot, Cannot));
}

/// CR 704.5a: at 2 life the loop's second repetition ends the game, which is performed.
#[test]
fn b12b_a_repetition_ending_the_game_is_performed() {
    let (base, a) = bolt_samwise(2);
    assert_eq!(ctrl_verdict(&base, Loop::Familiar, &[]), Performs);
    assert_eq!(f_and_s(&a), (Cannot, Cannot));
}

#[test]
fn b13_at_one_life_the_first_repetition_ends_the_game() {
    let (_, a) = bolt_samwise(1);
    assert_eq!(f_and_s(&a).1, Performs);
}

/// S′ (CR 608.2b): each stop of F′'s read, settled by passes to P0's empty-stack priority.
fn s_primes(a: &Answered) -> Vec<PeriodVerdict> {
    let (read, _) = judged(&a.window, &a.f, 128);
    assert_eq!(read.verdict, Cannot);
    assert!(!read.stops.is_empty());
    (read.stops.into_iter())
        .map(|stop| verdict(&a.window, &Loop::Familiar.settle(stop, at_empty_stack)))
        .collect()
}

/// Cauldron Familiar's "Sacrifice a Food" is paid by any Food: the stop's return is paid with the
/// one Food its prompt offers, though the period minted its recorded Food in another order.
#[test]
fn u1_a_minted_food_cost_is_paid_with_the_food_offered() {
    let (_, a) = bolt_samwise(12);
    let read = s_primes(&a);
    assert!(read.iter().all(|v| *v == Cannot), "{read:?}");
}

/// Exiling the only outlet: a filler run that would pay a cost with a recorded non-minted object
/// keeps its recorded selection and stops there.
#[test]
fn u1b_a_recorded_unminted_cost_is_not_forced() {
    let a = swords_at(&familiar(&[]), FEEDER);
    let read = s_primes(&a);
    assert!(read.iter().all(|v| *v == Cannot), "{read:?}");
}

/// CR 732.2b + CR 405.5: the Bolt window's zero place, its Bolt answer on Samwise Gamgee, and the
/// frame that answer settles at.
#[test]
fn zp1_the_zero_place_holds_the_bolt_answer_and_settles_below_the_food_trigger() {
    let mut base = familiar(&[]);
    let bolt = plant(&mut base, "Lightning Bolt", P1, Zone::Hand);
    plant(&mut base, "Mountain", P1, Zone::Battlefield);
    let window = declare(base);
    let stop = ZeroPlaceStop::Loop {
        proposer: P0,
        floor: 0,
    };
    assert_eq!(zero_place_shorten(&window, P1), Some((SHORTEN_0, stop)));
    let zero = zero_place(&window, P1).expect("a zero place");
    assert_eq!((&zero.shorten, zero.stop), (&SHORTEN_0, stop));
    let answer = zero
        .first_answer(
            &mut DefuseBudget::new(256),
            |_, c| c,
            |answer, _| match answer.actions.as_slice() {
                [GameAction::CastSpell { object_id, .. }, pick] => {
                    *object_id == bolt && target_of(pick) == Some(SAMWISE)
                }
                _ => false,
            },
        )
        .expect("Bolt on Samwise Gamgee");
    assert_eq!(answer.entries.len(), 1);
    let bolt_resolved = Loop::Familiar.settle(answer.end.clone(), |state| {
        has_priority(state, P0) && !state.stack.iter().any(|e| answer.entries.contains(&e.id))
    });
    assert_eq!(bolt_resolved.stack.len(), 1, "Samwise's Food trigger");
    assert!(!stop.settled(&bolt_resolved, &answer.entries));
    let s = Loop::Familiar.settle(bolt_resolved, at_empty_stack);
    assert!(stop.settled(&s, &answer.entries));
}

/// P0 performs the Familiar loop by hand, declining the "you may" and sacrificing the newest
/// Food, to its next offer.
fn remint(mut state: GameState) -> GameState {
    let foods = |state: &GameState| -> Vec<ObjectId> {
        (state.battlefield.iter().copied())
            .filter(|id| {
                let object = &state.objects[id];
                object.controller == P0 && object.card_types.subtypes.iter().any(|s| s == "Food")
            })
            .collect()
    };
    for _ in 0..400 {
        if matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }) {
            return state;
        }
        let player = state.waiting_for.acting_player().expect("a player acts");
        let activate = |source_id| GameAction::ActivateAbility {
            source_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        let action = match &state.waiting_for {
            WaitingFor::Priority { player } if *player == P0 && state.stack.is_empty() => {
                match state.objects[&FAMILIAR].zone {
                    Zone::Battlefield => activate(FEEDER),
                    Zone::Graveyard if !foods(&state).is_empty() => activate(FAMILIAR),
                    _ => GameAction::PassPriority,
                }
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            _ => {
                let legal = legal_actions(&state);
                let newest = foods(&state).into_iter().max();
                (legal.iter())
                    .find(
                        |a| matches!(a, GameAction::SelectCards { cards } if cards == &[FAMILIAR]),
                    )
                    .or_else(|| {
                        legal.iter().find(|a| {
                            matches!(a, GameAction::SelectCards { cards }
                                if newest.is_some_and(|food| cards == &[food]))
                        })
                    })
                    .or_else(|| {
                        (legal.iter()).find(|a| {
                            matches!(a, GameAction::DecideOptionalEffect { accept: false })
                        })
                    })
                    .or_else(|| legal.first())
                    .cloned()
                    .expect("an answer")
            }
        };
        apply(&mut state, player, action).expect("a step of the loop");
    }
    panic!("no offer: {:?}", state.waiting_for);
}

/// Exiling Pawn of Ulamog removes only a declined "you may create", so the period performs; P1
/// holds the answer when the period is recorded.
#[test]
fn pw_exiling_a_pawn_whose_trigger_was_declined_is_no_defuse() {
    let mut restored = familiar(&[]);
    let pawn = plant(&mut restored, "Pawn of Ulamog", P0, Zone::Battlefield);
    let swords = plant(&mut restored, "Swords to Plowshares", P1, Zone::Hand);
    plant(&mut restored, "Plains", P1, Zone::Battlefield);
    apply(&mut restored, P0, GameAction::DeclineShortcut).expect("decline");
    let (window, ctrl) = s_ctrl(&remint(restored), Loop::Familiar, &[]);
    assert!(at_empty_stack(&ctrl), "{:?}", ctrl.waiting_for);
    assert_eq!(verdict(&window, &ctrl), Performs);
    let a = cast_at(window, Loop::Familiar, swords, pawn);
    assert_eq!(a.s.objects[&pawn].zone, Zone::Exile);
    assert_eq!(f_and_s(&a), (Performs, Performs));
}

// ------------------------------------------------------------------ Phyrexian Altar boards

/// Prefers answers naming Gravecrawler, then black mana.
fn altar_score(gravecrawler: ObjectId, action: &GameAction) -> i32 {
    2 * i32::from(action.related_object_ids().contains(&gravecrawler))
        + i32::from(matches!(
            action,
            GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Black),
                ..
            }
        ))
}

fn altar_settle(state: &mut GameState, gravecrawler: ObjectId) {
    for _ in 0..200 {
        match &state.waiting_for {
            WaitingFor::LoopShortcut { .. } => return,
            WaitingFor::Priority { .. } if state.stack.is_empty() => return,
            WaitingFor::Priority { player } => {
                let player = *player;
                apply(state, player, GameAction::PassPriority).expect("a pass");
            }
            _ => {
                let player = state.waiting_for.acting_player().expect("a player acts");
                let best = legal_actions(state)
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
                    .max_by_key(|(at, a)| (altar_score(gravecrawler, a), std::cmp::Reverse(*at)))
                    .map(|(_, a)| a)
                    .expect("an answer");
                apply(state, player, best).expect("an answer");
            }
        }
    }
    panic!("no settle: {:?}", state.waiting_for);
}

/// P0: Phyrexian Altar (two when `two`), Walking Corpse, Swamp and Zulaport Cutthroat, with
/// Gravecrawler cast from the graveyard and sacrificed to the Altar, driven to the offer.
fn altar_offer(two: bool) -> (GameState, ObjectId) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    if two {
        scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Zulaport Cutthroat", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let mut state = runner.state().clone();
    let card_id = state.objects[&gravecrawler].card_id;
    apply(
        &mut state,
        P0,
        GameAction::CastSpell {
            object_id: gravecrawler,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("cast Gravecrawler");
    altar_settle(&mut state, gravecrawler);
    let index = (state.objects[&altar].abilities.iter())
        .position(|ability| ability.kind == AbilityKind::Activated)
        .expect("the Altar's ability");
    apply(
        &mut state,
        P0,
        GameAction::ActivateAbility {
            source_id: altar,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("sacrifice Gravecrawler");
    altar_settle(&mut state, gravecrawler);
    assert!(matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }));
    (state, altar)
}

const SHATTER: [(&str, Zone); 3] = [
    ("Shatter", Zone::Hand),
    ("Mountain", Zone::Battlefield),
    ("Mountain", Zone::Battlefield),
];

/// P1 shortens at place 0 and casts Shatter on the period's Altar, with two Mountains.
fn altar_answered(base: &GameState, altar: ObjectId) -> Answered {
    let mut base = base.clone();
    plant(&mut base, "Mountain", P1, Zone::Battlefield);
    answered(&base, Loop::Familiar, "Shatter", "Mountain", altar)
}

/// With two Altars, Altar B pays Gravecrawler's {B}: not a defuse, and a cast play the search
/// cannot fill reads Unproven.
#[test]
fn alt2_a_lost_cast_play_reads_unproven() {
    let (base, altar) = altar_offer(true);
    assert_eq!(ctrl_verdict(&base, Loop::Familiar, &SHATTER), Performs);
    assert_eq!(f_and_s(&altar_answered(&base, altar)), (Unproven, Unproven));
}

/// With one Altar the loop is defused by the card, but the lost play is in no Engine B cycle, so
/// the authority reads Unproven.
#[test]
fn alt1_a_lost_play_in_no_cycle_reads_unproven() {
    let (base, altar) = altar_offer(false);
    assert_eq!(ctrl_verdict(&base, Loop::Familiar, &SHATTER), Performs);
    assert_eq!(f_and_s(&altar_answered(&base, altar)).1, Unproven);
}

#[test]
fn qw_no_responder_window_has_no_performability() {
    let state = familiar(&[]);
    let mut budget = DefuseBudget::new(1);
    assert!(period_performability(&state, &state, &mut budget).is_none());
    assert_eq!(budget.spent(), 0);
}
