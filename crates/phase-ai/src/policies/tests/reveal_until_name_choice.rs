//! Pin for [`crate::policies::reveal_until_name_choice::RevealUntilNameChoicePolicy`].
//!
//! Report: the AI casts Demonic Consultation ("Choose a card name. Exile the
//! top six cards of your library, then reveal cards from the top of your
//! library until you reveal a card with the chosen name. Put that card into
//! your hand and exile all other cards revealed this way.") as a tutor and
//! names a card that is not in its library, exiling its whole library and
//! losing at its next draw — sometimes on turn two, on the hardest setting.
//!
//! The engine's card-name candidate list leads with the resolving spell's own
//! name (useful for Pithing Needle style prompts), so with no policy firing on
//! the `ChooseOption` candidates the AI named "Demonic Consultation" — a
//! guaranteed miss in this singleton fixture.

use engine::ai_support::AiDecisionContract;
use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::DeckEntry;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::game_state::{
    CastPaymentMode, GameState, PlayerDeckPool, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use rand::rngs::SmallRng;
use rand::SeedableRng;
use std::sync::Arc;

use crate::config::{create_config, create_config_for_players, AiDifficulty, Platform};
use crate::policies::PolicyVerdict;
use crate::search::{choose_action, choose_action_with_issued_contract};
use crate::session::AiSession;

const CONSULTATION: &str = "Demonic Consultation";
const ORACLE: &str = "Thassa's Oracle";
const LAB_MANIAC: &str = "Laboratory Maniac";
const FBLTHP: &str = "Fblthp, Impossibly Lost";

/// P0's library, top first. Twelve cards, so the named card can sit below the
/// six that Consultation exiles first.
const LIBRARY: [&str; 12] = [
    "Swamp", "Island", "Swamp", "Island", "Swamp", "Island", "Swamp", "Island", "Swamp", "Island",
    "Swamp", "Island",
];

fn integration_card_db() -> CardDatabase {
    CardDatabase::from_integration_fixture().expect("integration fixture should load")
}

/// A decklist entry carrying the database face, so deck knowledge keys it by
/// the same printed identity as the cards the scenario creates from `db`.
/// Names the fixture lacks (basic lands here) fall back to a bare face.
fn deck_entry(db: &CardDatabase, name: &str, count: u32) -> DeckEntry {
    let card = db
        .get_face_by_name(name)
        .cloned()
        .unwrap_or_else(|| CardFace {
            name: name.to_string(),
            mana_cost: ManaCost::zero(),
            ..Default::default()
        });
    DeckEntry { card, count }
}

/// The empty-library payoff P0 has set up, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Payoff {
    None,
    /// Thassa's Oracle cast and waiting on the stack (the cEDH win line).
    OracleOnStack,
    /// Thassa's Oracle resolved; its enters trigger waits on the stack.
    OracleTriggerOnStack,
    /// Fblthp, Impossibly Lost cast and waiting on the stack: it wins on an
    /// empty library only from a combat-damage trigger, so it is no payoff.
    FblthpOnStack,
    /// Thassa's Oracle on the stack with P1's Counterspell on top of it.
    OracleCountered,
    /// Thassa's Oracle's enters trigger on the stack while P1 controls
    /// Platinum Angel ("your opponents can't win the game").
    OracleTriggerUnderPlatinumAngel,
    /// Laboratory Maniac on the battlefield, phased out by P0's own Slip Out
    /// the Back, so its draw replacement does not function.
    LabManiacPhasedOut,
    /// Thassa's Oracle on the stack while P1 controls Torpor Orb, so its
    /// enters trigger would never trigger.
    OracleUnderTorporOrb,
    /// Thassa's Oracle on the stack with P1's Unsubstantiate on top of it.
    OracleBounced,
    /// Laboratory Maniac on the battlefield with P1's Swords to Plowshares on
    /// the stack targeting it.
    LabManiacExiled,
    /// Laboratory Maniac on the battlefield.
    LabManiacInPlay,
    /// Thassa's Oracle on the stack while P1's Dress Down ("Creatures lose all
    /// abilities.") is on the battlefield: the Oracle would enter without its
    /// enters trigger (CR 611.3c).
    OracleUnderDressDown,
    /// Thassa's Oracle on the stack while P1 controls Elesh Norn, Mother of
    /// Machines ("Permanents entering don't cause abilities of permanents your
    /// opponents control to trigger."), which stops the Oracle's trigger.
    OracleUnderOpposingEleshNorn,
    /// Thassa's Oracle on the stack while P0 controls Elesh Norn, Mother of
    /// Machines, which stops only P1's permanents' triggers.
    OracleUnderOwnEleshNorn,
    /// Thassa's Oracle's enters trigger on the stack with P1's Time Stop
    /// ("End the turn.") on top of it.
    OracleTriggerUnderTimeStop,
    /// P0's upkeep: Phyrexian Arena's trigger ("you draw a card and lose 1
    /// life") on the stack and Laboratory Maniac on the battlefield.
    LabManiacInUpkeep,
    /// [`Payoff::LabManiacInUpkeep`], with Laboratory Maniac phased out by P0's
    /// own Slip Out the Back in response to the Arena trigger.
    LabManiacPhasedOutInUpkeep,
}

impl Payoff {
    /// The position starts in P0's upkeep with Phyrexian Arena's trigger on
    /// the stack, rather than in P0's main phase.
    fn in_arena_upkeep(self) -> bool {
        matches!(
            self,
            Payoff::LabManiacInUpkeep | Payoff::LabManiacPhasedOutInUpkeep
        )
    }
}

/// P0 in its main phase with Demonic Consultation in hand, mana for it (and
/// for Thassa's Oracle), a twelve-card library and a registered decklist.
/// With `Payoff::OracleOnStack` the Oracle has been cast and P0 holds
/// priority with it on the stack.
fn consultation_board(payoff: Payoff) -> (GameRunner, ObjectId) {
    let (runner, consult, _) = consultation_board_with(payoff, |_| None);
    (runner, consult)
}

/// [`consultation_board`] plus one more card that `extra` adds to the scenario
/// (a sibling of Consultation's effect class built from its Oracle text).
fn consultation_board_with(
    payoff: Payoff,
    extra: impl FnOnce(&mut GameScenario) -> Option<ObjectId>,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let db = integration_card_db();
    let mut scenario = GameScenario::new_n_player(2, 0x0c0_5017);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    let consult = scenario.add_real_card(P0, CONSULTATION, Zone::Hand, &db);
    let extra = extra(&mut scenario);
    let oracle = matches!(
        payoff,
        Payoff::OracleOnStack
            | Payoff::OracleTriggerOnStack
            | Payoff::OracleCountered
            | Payoff::OracleTriggerUnderPlatinumAngel
            | Payoff::OracleUnderTorporOrb
            | Payoff::OracleBounced
            | Payoff::OracleUnderDressDown
            | Payoff::OracleUnderOpposingEleshNorn
            | Payoff::OracleUnderOwnEleshNorn
            | Payoff::OracleTriggerUnderTimeStop
    )
    .then(|| scenario.add_real_card(P0, ORACLE, Zone::Hand, &db));
    // P1's response to the payoff, cast once the payoff is in place, and
    // whether it targets the payoff.
    let response = match payoff {
        Payoff::OracleCountered => Some(("Counterspell", true)),
        Payoff::OracleBounced => Some(("Unsubstantiate", true)),
        Payoff::LabManiacExiled => Some(("Swords to Plowshares", true)),
        Payoff::OracleTriggerUnderTimeStop => Some(("Time Stop", false)),
        _ => None,
    }
    .map(|(name, targets)| (scenario.add_real_card(P1, name, Zone::Hand, &db), targets));
    // Permanents already on the battlefield, by controller.
    let resident = match payoff {
        Payoff::OracleUnderTorporOrb => Some((P1, "Torpor Orb")),
        Payoff::OracleTriggerUnderPlatinumAngel => Some((P1, "Platinum Angel")),
        Payoff::OracleUnderDressDown => Some((P1, "Dress Down")),
        Payoff::OracleUnderOpposingEleshNorn => Some((P1, "Elesh Norn, Mother of Machines")),
        Payoff::OracleUnderOwnEleshNorn => Some((P0, "Elesh Norn, Mother of Machines")),
        Payoff::LabManiacInUpkeep | Payoff::LabManiacPhasedOutInUpkeep => {
            Some((P0, "Phyrexian Arena"))
        }
        _ => None,
    };
    if let Some((controller, name)) = resident {
        scenario.add_real_card(controller, name, Zone::Battlefield, &db);
    }
    let slip = matches!(
        payoff,
        Payoff::LabManiacPhasedOut | Payoff::LabManiacPhasedOutInUpkeep
    )
    .then(|| scenario.add_real_card(P0, "Slip Out the Back", Zone::Hand, &db));
    let fblthp = (payoff == Payoff::FblthpOnStack)
        .then(|| scenario.add_real_card(P0, FBLTHP, Zone::Hand, &db));
    let lab_maniac = matches!(
        payoff,
        Payoff::LabManiacInPlay
            | Payoff::LabManiacPhasedOut
            | Payoff::LabManiacExiled
            | Payoff::LabManiacInUpkeep
            | Payoff::LabManiacPhasedOutInUpkeep
    )
    .then(|| scenario.add_real_card(P0, LAB_MANIAC, Zone::Battlefield, &db));
    let p0_mana = || {
        [ManaType::Black, ManaType::Blue, ManaType::Blue]
            .into_iter()
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
    };
    scenario.with_mana_pool(P0, p0_mana().collect());
    if response.is_some() {
        // Time Stop costs {4}{U}{U}; the other responses fit in {U}{U}{W}.
        let extra_generic = if payoff == Payoff::OracleTriggerUnderTimeStop {
            4
        } else {
            0
        };
        scenario.with_mana_pool(
            P1,
            [ManaType::Blue, ManaType::Blue, ManaType::White]
                .into_iter()
                .chain(std::iter::repeat_n(ManaType::Colorless, extra_generic))
                .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .collect(),
        );
    }
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.deck_pools.push(PlayerDeckPool {
            player: P0,
            current_main: Arc::new(vec![
                deck_entry(&db, CONSULTATION, 1),
                deck_entry(&db, ORACLE, 1),
                deck_entry(&db, LAB_MANIAC, 1),
                deck_entry(&db, FBLTHP, 1),
                deck_entry(&db, "Swamp", 6),
                deck_entry(&db, "Island", 6),
            ]),
            ..Default::default()
        });
        state.all_card_names = [
            CONSULTATION,
            ORACLE,
            LAB_MANIAC,
            FBLTHP,
            "Swamp",
            "Island",
            "Lightning Bolt",
        ]
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>()
        .into();
    }
    if payoff.in_arena_upkeep() {
        // Start P0's turn: the untap step passes and Phyrexian Arena's upkeep
        // trigger goes on the stack (CR 503.1). Mana empties between steps, so
        // P0's pool is refilled in the upkeep.
        {
            let state = runner.state_mut();
            state.turn_number = 2;
            state.phase = Phase::Untap;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }
        runner.advance_to_upkeep();
        let state = runner.state_mut();
        for unit in p0_mana() {
            let _ = state.add_mana_to_pool(P0, unit);
        }
        assert!(
            state.phase == Phase::Upkeep
                && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
                && matches!(
                    state.stack.last(),
                    Some(entry) if entry.controller == P0
                        && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                ),
            "reach: P0 holds priority in its upkeep over Phyrexian Arena's trigger, got {:?} {:?} {:?}",
            state.phase,
            state.waiting_for,
            state.stack
        );
    }
    if let Some(oracle) = oracle {
        runner.cast(oracle).commit();
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach: Thassa's Oracle waits on the stack"
        );
    }
    if matches!(
        payoff,
        Payoff::OracleTriggerOnStack
            | Payoff::OracleTriggerUnderPlatinumAngel
            | Payoff::OracleTriggerUnderTimeStop
    ) {
        // Both players pass: the Oracle resolves and its enters trigger goes on
        // the stack, with P0 (the active player) receiving priority first.
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("passing priority is legal");
        }
        let state = runner.state();
        assert!(
            matches!(
                state.stack.last().map(|entry| &entry.kind),
                Some(StackEntryKind::TriggeredAbility { .. })
            ),
            "reach: Thassa's Oracle's enters trigger waits on the stack, got {:?}",
            state.stack
        );
    }
    if let (Some(slip), Some(lab_maniac)) = (slip, lab_maniac) {
        // Both players pass once: only Slip Out the Back resolves, and anything
        // below it (Phyrexian Arena's trigger) stays on the stack.
        let stack_below = runner.state().stack.len();
        runner.cast(slip).target_object(lab_maniac).commit();
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("passing priority is legal");
        }
        let state = runner.state();
        assert!(
            state.objects[&lab_maniac].phase_status.is_phased_out()
                && state.stack.len() == stack_below
                && matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "reach: Slip Out the Back phased Laboratory Maniac out and P0 holds priority, got {:?} {:?}",
            state.waiting_for,
            state.stack
        );
    }
    if let Some((response, targets)) = response {
        let target = oracle
            .or(lab_maniac)
            .expect("a response needs a payoff to answer");
        // P0 passes; P1 answers the payoff and passes, so P0 holds priority
        // facing the response.
        let stack_before = runner.state().stack.len();
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
        let cast = runner.cast(response);
        if targets {
            cast.target_object(target).commit();
        } else {
            cast.commit();
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "reach: P0 faces P1's response, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            (
                state.stack.len(),
                state.stack.last().map(|entry| entry.controller)
            ),
            (stack_before + 1, Some(P1)),
            "reach: P1's response sits on top of the stack, got {:?}",
            state.stack
        );
    }
    if let Some(fblthp) = fblthp {
        runner.cast(fblthp).free_cast().commit();
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach: Fblthp waits on the stack"
        );
    }
    if payoff == Payoff::OracleUnderDressDown {
        // Dress Down is a battlefield resident, not a response: no opposing
        // entry is on the stack, so only the engine's entry read can hold.
        let state = runner.state();
        assert!(
            state.stack.len() == 1
                && state.stack.iter().all(|entry| entry.controller == P0
                    && Some(entry.source_id) == oracle
                    && matches!(entry.kind, StackEntryKind::Spell { .. })),
            "reach: the stack holds exactly P0's Thassa's Oracle spell, got {:?}",
            state.stack
        );
    }
    (runner, consult, extra)
}

/// [`consultation_board`], then Consultation is cast and resolves up to its
/// card-name prompt.
fn consultation_name_prompt(payoff: Payoff) -> GameState {
    consultation_name_prompt_runner(payoff).state().clone()
}

/// [`consultation_name_prompt`], keeping the runner parked at the prompt.
fn consultation_name_prompt_runner(payoff: Payoff) -> GameRunner {
    let (mut runner, consult) = consultation_board(payoff);
    let stack_below = runner.state().stack.len();
    runner.cast(consult).resolve();
    let state = runner.state();
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ),
        "reach: Demonic Consultation must halt on its card-name prompt, got {:?}",
        state.waiting_for
    );
    // CR 608.2n: the resolving spell stays in the stack zone until the final
    // part of its resolution, though its stack entry is already popped.
    assert_eq!(
        state.stack.len(),
        stack_below,
        "reach: only the payoff waits below"
    );
    assert_eq!(
        state.objects[&consult].zone,
        Zone::Stack,
        "reach: Consultation is mid-resolution"
    );
    runner
}

fn casts(action: &Option<GameAction>, spell: ObjectId) -> bool {
    matches!(action, Some(GameAction::CastSpell { object_id, .. }) if *object_id == spell)
}

/// The AI's action at P0's priority on [`consultation_board`], after a reach
/// guard that casting Consultation is a legal candidate there.
fn priority_action(payoff: Payoff) -> (Option<GameAction>, ObjectId) {
    let (runner, consult) = consultation_board(payoff);
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "reach: P0 holds priority, got {:?}",
        state.waiting_for
    );
    assert!(
        engine::ai_support::candidate_actions(state)
            .iter()
            .any(|candidate| casts(&Some(candidate.action.clone()), consult)),
        "reach: casting Demonic Consultation must be a legal candidate"
    );
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    (choose_action(state, P0, &config, &mut rng), consult)
}

fn chosen_name(state: &GameState, difficulty: AiDifficulty) -> String {
    let config = create_config(difficulty, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    match choose_action(state, P0, &config, &mut rng) {
        Some(GameAction::ChooseOption { choice }) => choice,
        other => panic!("expected a card-name answer, got {other:?}"),
    }
}

fn library_names(state: &GameState) -> Vec<String> {
    state
        .library_of(P0)
        .iter()
        .map(|id| state.objects[id].name.clone())
        .collect()
}

#[test]
fn consultation_as_a_tutor_names_a_card_still_in_the_library() {
    let state = consultation_name_prompt(Payoff::None);
    let library = library_names(&state);
    for difficulty in [AiDifficulty::Medium, AiDifficulty::VeryHard] {
        let name = chosen_name(&state, difficulty);
        assert!(
            library.contains(&name),
            "{difficulty:?}: named {name:?}, which is not in the library {library:?} — \
             Consultation would exile the whole library"
        );
    }
}

#[test]
fn consultation_under_thassas_oracle_names_a_card_not_in_the_library() {
    // The Thassa's Oracle + Demonic Consultation win: the Oracle is on the stack
    // under Consultation, so emptying the library is the point.
    let state = consultation_name_prompt(Payoff::OracleOnStack);
    let library = library_names(&state);
    let name = chosen_name(&state, AiDifficulty::VeryHard);
    assert!(
        !library.contains(&name),
        "with Thassa's Oracle waiting on the stack the AI must empty its library, \
         but named {name:?}, which is in {library:?}"
    );
}

#[test]
fn consultation_with_a_lab_maniac_in_play_names_a_card_not_in_the_library() {
    let state = consultation_name_prompt(Payoff::LabManiacInPlay);
    let library = library_names(&state);
    let name = chosen_name(&state, AiDifficulty::VeryHard);
    assert!(
        !library.contains(&name),
        "with Laboratory Maniac in play the AI must empty its library, \
         but named {name:?}, which is in {library:?}"
    );
}

#[test]
fn consultation_is_held_without_an_empty_library_payoff() {
    let (action, consult) = priority_action(Payoff::None);
    assert!(
        !casts(&action, consult),
        "with no empty-library payoff the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_cast_in_response_to_thassas_oracle() {
    let (action, consult) = priority_action(Payoff::OracleOnStack);
    assert!(
        casts(&action, consult),
        "with Thassa's Oracle on the stack the AI must respond with Demonic Consultation, \
         chose {action:?}"
    );
}

#[test]
fn deck_knowledge_accounts_the_resolving_consultation() {
    // Without this, the resolving Consultation counts as still in the library
    // and naming it looks like a coin flip instead of a guaranteed miss.
    let state = consultation_name_prompt(Payoff::None);
    let left =
        crate::policies::reveal_until_name_choice::remaining_copies(&state, P0, CONSULTATION);
    assert_eq!(left, 0, "the resolving Consultation is not in the library");
}

#[test]
fn consultation_is_cast_in_response_to_thassas_oracle_trigger() {
    let (action, consult) = priority_action(Payoff::OracleTriggerOnStack);
    assert!(
        casts(&action, consult),
        "with Thassa's Oracle's enters trigger on the stack the AI must respond with \
         Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_under_thassas_oracle_trigger_names_a_card_not_in_the_library() {
    let state = consultation_name_prompt(Payoff::OracleTriggerOnStack);
    let library = library_names(&state);
    let name = chosen_name(&state, AiDifficulty::VeryHard);
    assert!(
        !library.contains(&name),
        "with Thassa's Oracle's trigger waiting the AI must empty its library, \
         but named {name:?}, which is in {library:?}"
    );
}

#[test]
fn consultation_is_held_under_a_library_win_that_is_not_an_enters_trigger() {
    // Fblthp's "if your library has no cards in it, you win the game" rides a
    // combat-damage trigger, so emptying the library under it only loses.
    let (action, consult) = priority_action(Payoff::FblthpOnStack);
    assert!(
        !casts(&action, consult),
        "Fblthp on the stack is no empty-library payoff; the AI must hold \
         Demonic Consultation, chose {action:?}"
    );
}

/// The policy's own verdict on the first legal candidate `pick` selects.
fn gate_verdict(state: &GameState, pick: impl Fn(&GameAction) -> bool) -> PolicyVerdict {
    let candidate = engine::ai_support::candidate_actions(state)
        .into_iter()
        .find(|candidate| pick(&candidate.action))
        .expect("reach: the gated action is a legal candidate");
    policy_verdict(state, &candidate)
}

/// The policy's own verdict on `candidate` at `state`.
fn policy_verdict(
    state: &GameState,
    candidate: &engine::ai_support::CandidateAction,
) -> PolicyVerdict {
    use crate::context::AiContext;
    use crate::policies::context::{PolicyContext, SearchDepth};
    use crate::policies::reveal_until_name_choice::RevealUntilNameChoicePolicy;
    use crate::policies::TacticalPolicy;
    use engine::ai_support::AiDecisionContext;

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut context = AiContext::empty(&config.weights);
    context.player = P0;
    let decision = AiDecisionContext {
        waiting_for: state.waiting_for.clone(),
        candidates: Vec::new(),
    };
    let ctx = PolicyContext {
        state,
        decision: &decision,
        candidate,
        ai_player: P0,
        config: &config,
        context: &context,
        cast_facts: None,
        search_depth: SearchDepth::Root,
    };
    RevealUntilNameChoicePolicy.verdict(&ctx)
}

/// The policy's own verdict on casting Consultation from [`consultation_board`].
fn commit_gate_verdict(payoff: Payoff) -> PolicyVerdict {
    let (runner, consult) = consultation_board(payoff);
    gate_verdict(runner.state(), |action| {
        casts(&Some(action.clone()), consult)
    })
}

fn is_reject(verdict: &PolicyVerdict) -> bool {
    matches!(verdict, PolicyVerdict::Reject { .. })
}

#[test]
fn commit_gate_allows_consultation_with_a_lab_maniac_in_play() {
    // Positive control: with no payoff the same helper sees a veto.
    assert!(
        is_reject(&commit_gate_verdict(Payoff::None)),
        "reach: without a payoff the gate rejects the cast"
    );
    assert!(
        !is_reject(&commit_gate_verdict(Payoff::LabManiacInPlay)),
        "Laboratory Maniac in play turns an empty library into a win; the gate must allow the cast"
    );
}

/// Divining Witch, verified against `data/card-data.json`.
const DIVINING_WITCH_ORACLE: &str = "{1}{B}, {T}, Discard a card: Choose a card name. Exile the top six cards of your library, then reveal cards from the top of your library until you reveal a card with the chosen name. Put that card into your hand and exile all other cards revealed this way.";

/// Spoils of the Vault, verified against `data/card-data.json`.
const SPOILS_OF_THE_VAULT_ORACLE: &str = "Choose a card name. Reveal cards from the top of your library until you reveal a card with that name, then put that card into your hand. Exile all other cards revealed this way, and you lose 1 life for each of the exiled cards.";

/// Divining Witch's activation on [`consultation_board_with`]: the gate's
/// verdict on activating it.
fn divining_witch_verdict(payoff: Payoff) -> PolicyVerdict {
    let (runner, _, witch) = consultation_board_with(payoff, |scenario| {
        Some(
            scenario
                .add_creature_from_oracle(P0, "Divining Witch", 1, 1, DIVINING_WITCH_ORACLE)
                .id(),
        )
    });
    let witch = witch.expect("reach: Divining Witch is on the battlefield");
    gate_verdict(
        runner.state(),
        |action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == witch),
    )
}

#[test]
fn commit_gate_holds_divining_witch_activation_until_it_wins() {
    // Same effect as Consultation, on an activated ability: activating it with
    // no payoff exiles seven or more cards for one, every turn.
    assert!(
        is_reject(&divining_witch_verdict(Payoff::None)),
        "activating Divining Witch with no empty-library payoff must be held"
    );
    assert!(
        !is_reject(&divining_witch_verdict(Payoff::LabManiacInPlay)),
        "with Laboratory Maniac in play the activation wins; the gate must allow it"
    );
}

#[test]
fn commit_gate_leaves_spoils_of_the_vault_to_the_name_scorer() {
    // Spoils exiles nothing before it reveals, so with a well-chosen name it is
    // a working tutor: the gate must not veto it, while it still vetoes
    // Consultation on the very same board (positive control).
    let (runner, consult, spoils) = consultation_board_with(Payoff::None, |scenario| {
        let mut builder = scenario.add_spell_to_hand_from_oracle(
            P0,
            "Spoils of the Vault",
            true,
            SPOILS_OF_THE_VAULT_ORACLE,
        );
        builder.with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Black],
        });
        Some(builder.id())
    });
    let spoils = spoils.expect("reach: Spoils of the Vault is in hand");
    let state = runner.state();
    assert!(
        is_reject(&gate_verdict(state, |action| casts(
            &Some(action.clone()),
            consult
        ))),
        "reach: the gate is live on this board"
    );
    assert!(
        !is_reject(&gate_verdict(state, |action| casts(
            &Some(action.clone()),
            spoils
        ))),
        "Spoils of the Vault exiles nothing first; it must reach the name scorer, not the veto"
    );
}

// ─── F1: a set-up win that is already blocked is no payoff ──────────────────

#[test]
fn consultation_is_held_when_the_oracle_is_being_countered() {
    // CR 701.6a: Counterspell resolves after Consultation, so the Oracle never
    // enters and its win never checks the emptied library.
    let (action, consult) = priority_action(Payoff::OracleCountered);
    assert!(
        !casts(&action, consult),
        "with Counterspell on the Oracle the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_when_the_oracle_is_being_bounced() {
    // Unsubstantiate returns the Oracle spell to hand after Consultation
    // resolves, so the Oracle never enters.
    let (action, consult) = priority_action(Payoff::OracleBounced);
    assert!(
        !casts(&action, consult),
        "with Unsubstantiate on the Oracle the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_while_an_opponent_has_torpor_orb() {
    // CR 603.6a: under Torpor Orb the Oracle enters without triggering.
    let (action, consult) = priority_action(Payoff::OracleUnderTorporOrb);
    assert!(
        !casts(&action, consult),
        "under Torpor Orb the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_when_laboratory_maniac_is_being_exiled() {
    // Swords to Plowshares exiles the Maniac before the AI's next draw.
    let (action, consult) = priority_action(Payoff::LabManiacExiled);
    assert!(
        !casts(&action, consult),
        "with Swords to Plowshares on Laboratory Maniac the AI must hold Demonic \
         Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_while_an_opponent_has_platinum_angel() {
    // CR 104.2b + CR 101.2: "your opponents can't win the game" beats the
    // Oracle trigger's win.
    let (action, consult) = priority_action(Payoff::OracleTriggerUnderPlatinumAngel);
    assert!(
        !casts(&action, consult),
        "under Platinum Angel the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_while_laboratory_maniac_is_phased_out() {
    // CR 702.26b: a phased-out Laboratory Maniac's replacement does not function.
    let (action, consult) = priority_action(Payoff::LabManiacPhasedOut);
    assert!(
        !casts(&action, consult),
        "with Laboratory Maniac phased out the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn commit_gate_vetoes_every_blocked_payoff_and_allows_every_live_one() {
    // Every position is checked before failing, so a regression names all the
    // payoffs it misjudges.
    let misjudged: Vec<(Payoff, bool)> = [
        (Payoff::None, true),
        (Payoff::FblthpOnStack, true),
        (Payoff::OracleCountered, true),
        (Payoff::OracleTriggerUnderPlatinumAngel, true),
        (Payoff::LabManiacPhasedOut, true),
        (Payoff::OracleUnderTorporOrb, true),
        (Payoff::OracleBounced, true),
        (Payoff::LabManiacExiled, true),
        (Payoff::OracleUnderDressDown, true),
        (Payoff::OracleUnderOpposingEleshNorn, true),
        (Payoff::OracleTriggerUnderTimeStop, true),
        (Payoff::LabManiacPhasedOutInUpkeep, true),
        (Payoff::OracleOnStack, false),
        (Payoff::OracleTriggerOnStack, false),
        (Payoff::LabManiacInPlay, false),
        (Payoff::OracleUnderOwnEleshNorn, false),
        (Payoff::LabManiacInUpkeep, false),
    ]
    .into_iter()
    .filter(|&(payoff, vetoed)| is_reject(&commit_gate_verdict(payoff)) != vetoed)
    .collect();
    assert!(
        misjudged.is_empty(),
        "the gate must veto exactly the positions where emptying the library does not win; \
         misjudged (payoff, should_veto): {misjudged:?}"
    );
}

// ─── F3: the miss preference decides the combo ──────────────────────────────

fn name_score(state: &GameState, name: &str) -> f64 {
    let candidate = engine::ai_support::CandidateAction {
        action: GameAction::ChooseOption {
            choice: name.to_string(),
        },
        metadata: engine::ai_support::ActionMetadata::for_actor(
            Some(P0),
            engine::ai_support::TacticalClass::Selection,
        ),
    };
    match policy_verdict(state, &candidate) {
        PolicyVerdict::Score { delta, .. } => delta,
        PolicyVerdict::Reject { reason } => panic!("unexpected Reject: {reason:?}"),
    }
}

#[test]
fn name_scores_prefer_a_miss_only_when_the_library_win_is_set_up() {
    // "Swamp" has six copies left in the library; "Lightning Bolt" has none.
    let tutor = consultation_name_prompt(Payoff::None);
    assert!(
        name_score(&tutor, "Swamp") > name_score(&tutor, "Lightning Bolt"),
        "as a tutor, a name in the library must outscore an absent one"
    );
    for payoff in [
        Payoff::OracleOnStack,
        Payoff::OracleTriggerOnStack,
        Payoff::LabManiacInPlay,
        Payoff::OracleUnderOwnEleshNorn,
    ] {
        let combo = consultation_name_prompt(payoff);
        assert!(
            name_score(&combo, "Lightning Bolt") > name_score(&combo, "Swamp"),
            "{payoff:?}: with the win set up, an absent name must outscore one in the library"
        );
    }
}

#[test]
fn thassas_oracle_line_wins_after_the_ai_names_its_card() {
    // Play the line out: from Consultation's name prompt under a cast Thassa's
    // Oracle, every decision is the AI's own, through the reveal, the Oracle's
    // resolution and its enters trigger, until the game ends.
    let mut runner = consultation_name_prompt_runner(Payoff::OracleOnStack);
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    for _ in 0..64 {
        let state = runner.state();
        if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            break;
        }
        let actor = state
            .waiting_for
            .acting_player()
            .expect("an undecided game has a deciding player");
        let action = choose_action(state, actor, &config, &mut rng)
            .unwrap_or_else(|| panic!("{actor:?} has no action at {:?}", state.waiting_for));
        runner.act(action).expect("the AI's chosen action is legal");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver {
                winner: Some(winner)
            } if winner == P0
        ),
        "the Thassa's Oracle + Demonic Consultation line must win for P0, ended at {:?}",
        runner.state().waiting_for
    );
}

const REFLECTION: &str = "Mystic Reflection";
const BEARS: &str = "Grizzly Bears";

fn pass_priority(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("the current player passes priority");
}

fn cast_from_priority(runner: &mut GameRunner, spell: ObjectId) {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the current player casts the spell");
}

/// Preserve the card order, candidate names and ordinary reducer actions of
/// #11776's seed-93 tactical reproduction.
fn consultation_against_reflection(with_reflection: bool) -> (GameRunner, ObjectId, ObjectId) {
    let db = integration_card_db();
    let mut scenario = GameScenario::new_n_player(2, 0x0c0_5017);
    scenario.at_phase(Phase::PreCombatMain);
    let oracle = scenario.add_real_card(P0, ORACLE, Zone::Hand, &db);
    let consultation = scenario.add_real_card(P0, CONSULTATION, Zone::Hand, &db);
    let bears = with_reflection.then(|| scenario.add_real_card(P1, BEARS, Zone::Battlefield, &db));
    let reflection =
        with_reflection.then(|| scenario.add_real_card(P1, REFLECTION, Zone::Hand, &db));
    let mana = |colors: &[ManaType]| {
        colors
            .iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect()
    };
    scenario.with_mana_pool(P0, mana(&[ManaType::Black, ManaType::Blue, ManaType::Blue]));
    if with_reflection {
        scenario.with_mana_pool(P1, mana(&[ManaType::Blue; 2]));
    }
    for player in [P0, P1] {
        for name in LIBRARY.iter().rev() {
            scenario.add_real_card(player, name, Zone::Library, &db);
        }
    }
    let mut runner = scenario.build();
    let card_names = || {
        [ORACLE, CONSULTATION, "Island", "Swamp", BEARS, REFLECTION]
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    runner.state_mut().deck_pools.push(PlayerDeckPool {
        player: P0,
        current_main: Arc::new(
            [(ORACLE, 1), (CONSULTATION, 1), ("Swamp", 6), ("Island", 6)]
                .into_iter()
                .map(|(name, count)| deck_entry(&db, name, count))
                .collect(),
        ),
        ..Default::default()
    });
    runner.state_mut().all_card_names = card_names();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    if let (Some(reflection), Some(bears)) = (reflection, bears) {
        pass_priority(&mut runner);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        );
        cast_from_priority(&mut runner, reflection);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(bears)),
                })
                .expect("Reflection targets the Bears");
        }
        pass_priority(&mut runner);
        pass_priority(&mut runner);
        let state = runner.state();
        assert_eq!(state.objects[&reflection].zone, Zone::Graveyard);
        assert!(state.stack.is_empty());
        assert_eq!(state.pending_damage_replacements.len(), 1);
        assert!(!state.pending_damage_replacements[0].is_consumed);
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
    cast_from_priority(&mut runner, oracle);
    runner.state_mut().all_card_names = card_names();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().objects[&oracle].zone, Zone::Stack);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].id, oracle);
    assert_eq!(runner.state().objects[&consultation].zone, Zone::Hand);
    (runner, oracle, consultation)
}

fn reach_reflection_line_name_prompt(
    runner: &mut GameRunner,
    oracle: ObjectId,
    consultation: ObjectId,
) {
    pass_priority(runner);
    pass_priority(runner);
    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::NamedChoice { player: P0, .. }
    ));
    assert_eq!(state.objects[&consultation].zone, Zone::Stack);
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, oracle);
    assert_eq!(state.library_of(P0).len(), LIBRARY.len());
}

fn assert_oracle_wins_after_consultation(runner: &mut GameRunner, oracle: ObjectId) {
    assert!(runner.state().library_of(P0).is_empty());
    pass_priority(runner);
    pass_priority(runner);
    let state = runner.state();
    assert_eq!(state.objects[&oracle].zone, Zone::Battlefield);
    assert_eq!(state.objects[&oracle].name, ORACLE);
    assert_eq!(state.stack.len(), 1);
    let trigger = &state.stack[0];
    assert_eq!((trigger.source_id, trigger.controller), (oracle, P0));
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    pass_priority(runner);
    pass_priority(runner);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
}

fn assert_reflected_oracle_keeps_the_game_running(state: &GameState, oracle: ObjectId) {
    assert_eq!(state.objects[&oracle].zone, Zone::Battlefield);
    assert_eq!(state.objects[&oracle].name, BEARS);
    assert!(state.stack.is_empty());
    assert!(!state.players[0].is_eliminated);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

#[test]
fn issued_tactical_consultation_holds_when_reflection_removes_the_payoff() {
    let mut config = create_config_for_players(AiDifficulty::VeryHard, Platform::Wasm, 2);
    config.search.time_budget_ms = Some(0);
    for with_reflection in [false, true] {
        let (mut runner, oracle, consultation) = consultation_against_reflection(with_reflection);
        let state = runner.state();
        let contract = AiDecisionContract::issue(state, P0);
        assert!(contract.candidates.iter().any(|candidate| {
            matches!(candidate.action, GameAction::CastSpell { object_id, .. } if object_id == consultation)
                && contract.permits(state, P0, &candidate.action)
        }), "reach: the engine offers a legal Consultation cast in both arms");
        let session = AiSession::arc_from_game(state);
        let mut rng = SmallRng::seed_from_u64(93);
        let action =
            choose_action_with_issued_contract(state, &config, &mut rng, &session, &contract)
                .expect("the tactical chooser returns an action");
        assert!(contract.permits(state, P0, &action));
        if with_reflection {
            // CR 707.5 + CR 603.6a: the entrant has the Bears' text, so no Oracle trigger.
            assert_eq!(action, GameAction::PassPriority);
            runner.act(action).expect("P0 passes instead of casting");
            pass_priority(&mut runner);
            let state = runner.state();
            assert_eq!(state.objects[&consultation].zone, Zone::Hand);
            assert_eq!(state.library_of(P0).len(), LIBRARY.len());
            assert_reflected_oracle_keeps_the_game_running(state, oracle);
        } else {
            assert!(matches!(
                action, GameAction::CastSpell { object_id, .. } if object_id == consultation
            ));
            runner
                .act(action)
                .expect("P0 casts Consultation for the combo");
            reach_reflection_line_name_prompt(&mut runner, oracle, consultation);
            let state = runner.state();
            let name = choose_action(state, P0, &config, &mut rng).expect("choose a card name");
            assert!(matches!(
                &name, GameAction::ChooseOption { choice } if !library_names(state).contains(choice)
            ));
            runner.act(name).expect("choose the absent card name");
            assert_eq!(runner.state().objects[&consultation].zone, Zone::Graveyard);
            assert_oracle_wins_after_consultation(&mut runner, oracle);
        }
    }
}

#[test]
fn consultation_name_policy_prefers_a_real_hit_when_reflection_removes_the_payoff() {
    const HIT: &str = "Island";
    const MISS: &str = CONSULTATION;
    for with_reflection in [false, true] {
        let (mut runner, oracle, consultation) = consultation_against_reflection(with_reflection);
        cast_from_priority(&mut runner, consultation);
        reach_reflection_line_name_prompt(&mut runner, oracle, consultation);
        let state = runner.state();
        let hit = state
            .library_of(P0)
            .iter()
            .skip(6)
            .copied()
            .find(|id| state.objects[id].name == HIT)
            .expect("the named Island exists below the first six cards");
        assert!(!library_names(state).iter().any(|name| name == MISS));

        let contract = AiDecisionContract::issue(state, P0);
        let named_actions: Vec<_> = contract
            .candidates
            .iter()
            .filter_map(|candidate| {
                let GameAction::ChooseOption { choice } = &candidate.action else {
                    return None;
                };
                Some((choice.as_str(), &candidate.action))
            })
            .collect();
        assert!([HIT, MISS]
            .into_iter()
            .all(|name| named_actions.iter().any(|(offered, _)| *offered == name)));
        let (preferred, other) = if with_reflection {
            (HIT, MISS)
        } else {
            (MISS, HIT)
        };
        let score = name_score(state, preferred);
        assert!(
            score > name_score(state, other),
            "the named-card policy must prefer {preferred} over {other} (Reflection: {with_reflection})"
        );
        assert!(named_actions
            .iter()
            .all(|(name, _)| name_score(state, name) <= score));
        let action = named_actions
            .into_iter()
            .find_map(|(name, action)| (name == preferred).then_some(action))
            .expect("the ranked name is a legal action");
        assert!(contract.permits(state, P0, action));
        runner
            .act(action.clone())
            .expect("choose the policy-preferred name");
        assert_eq!(runner.state().objects[&consultation].zone, Zone::Graveyard);
        if with_reflection {
            assert!(runner.state().players[0].hand.contains(&hit));
            assert!(!runner.state().library_of(P0).is_empty());
            pass_priority(&mut runner);
            pass_priority(&mut runner);
            assert_reflected_oracle_keeps_the_game_running(runner.state(), oracle);
        } else {
            assert_oracle_wins_after_consultation(&mut runner, oracle);
        }
    }
}

// ─── Re-review: payoffs the engine says won't trigger, and anything above ───

#[test]
fn consultation_is_held_under_a_resolved_dress_down() {
    // CR 611.3c: Dress Down's "Creatures lose all abilities." applies as the
    // Oracle enters, so it enters without its enters trigger.
    let (action, consult) = priority_action(Payoff::OracleUnderDressDown);
    assert!(
        !casts(&action, consult),
        "under Dress Down the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_under_an_opponents_elesh_norn() {
    // Elesh Norn, Mother of Machines stops the triggers of its controller's
    // opponents' permanents as they enter: the Oracle is one of them.
    let (action, consult) = priority_action(Payoff::OracleUnderOpposingEleshNorn);
    assert!(
        !casts(&action, consult),
        "under an opponent's Elesh Norn the AI must hold Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_cast_under_its_own_elesh_norn() {
    // The AI's own Elesh Norn stops only its opponents' permanents' triggers,
    // so the Oracle still triggers.
    let (action, consult) = priority_action(Payoff::OracleUnderOwnEleshNorn);
    assert!(
        casts(&action, consult),
        "with its own Elesh Norn in play the AI must respond to Thassa's Oracle with \
         Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_when_time_stop_is_above_the_oracle_trigger() {
    // CR 724.1b: Time Stop resolves after Consultation and exiles the trigger. This test checks the AI's whole decision; search also declines at BASE, so the gate table's OracleTriggerUnderTimeStop row and the name-score test are the ones that fail on revert.
    let (action, consult) = priority_action(Payoff::OracleTriggerUnderTimeStop);
    assert!(
        !casts(&action, consult),
        "with Time Stop above Thassa's Oracle's trigger the AI must hold Demonic \
         Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_cast_in_the_arena_upkeep_with_laboratory_maniac() {
    // Phyrexian Arena's trigger draws after Consultation empties the library,
    // and Laboratory Maniac turns that draw into a win (CR 614.1a).
    let (action, consult) = priority_action(Payoff::LabManiacInUpkeep);
    assert!(
        casts(&action, consult),
        "with Laboratory Maniac in play and Phyrexian Arena's draw pending the AI must \
         cast Demonic Consultation, chose {action:?}"
    );
}

#[test]
fn consultation_is_held_in_the_arena_upkeep_with_laboratory_maniac_phased_out() {
    // CR 702.26b: phased out, the Maniac's replacement doesn't apply to the
    // Arena's draw, so an empty library loses.
    let (action, consult) = priority_action(Payoff::LabManiacPhasedOutInUpkeep);
    assert!(
        !casts(&action, consult),
        "with Laboratory Maniac phased out the AI must hold Demonic Consultation in the \
         Arena upkeep, chose {action:?}"
    );
}

#[test]
fn name_scores_prefer_a_hit_when_the_payoff_will_not_win() {
    // The name prompt under a payoff that won't win scores like a tutor.
    for payoff in [
        Payoff::OracleUnderDressDown,
        Payoff::OracleTriggerUnderTimeStop,
        Payoff::OracleUnderOpposingEleshNorn,
    ] {
        let state = consultation_name_prompt(payoff);
        assert!(
            name_score(&state, "Swamp") > name_score(&state, "Lightning Bolt"),
            "{payoff:?}: the payoff won't win, so a name in the library must outscore an \
             absent one"
        );
    }
}

// ─── A cast copy is not a deck card, in both deck-knowledge loops ───────────

const SPOILS: &str = "Spoils of the Vault";

/// Copies of Spoils of the Vault that each deck-knowledge loop leaves in P0's
/// library: `(known remaining counts, unknown hidden pool)`. The hidden pool is
/// counted by identity with the decklist's own Spoils face, `spoils_face`.
fn spoils_left_by_both_loops(state: &GameState, spoils_face: &CardFace) -> (u32, usize) {
    let known = crate::policies::reveal_until_name_choice::remaining_copies(state, P0, SPOILS);
    let hidden =
        crate::deck_knowledge::unknown_hidden_pool(state, P0, &std::collections::HashSet::new())
            .iter()
            .filter(|face| *face == spoils_face)
            .count();
    (known, hidden)
}

#[test]
fn a_cast_copy_of_spoils_leaves_the_library_copy_counted() {
    // Two Spoils of the Vault in the decklist: one in the graveyard, one in the
    // library. Mizzix's Mastery ("Exile target card that's an instant or
    // sorcery from your graveyard. For each card exiled this way, copy it, and
    // you may cast the copy without paying its mana cost.") exiles the first
    // and casts a copy of it (CR 707.12): a nontoken copy that is no card from
    // the deck. Both loops must still count the library copy, while the copy
    // waits on the stack and while it resolves at its card-name prompt.
    let db = integration_card_db();
    let spoils_entry = deck_entry(&db, SPOILS, 2);
    let mut scenario = GameScenario::new_n_player(2, 0x15_0c4);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &[SPOILS, "Swamp", "Swamp", "Swamp"]);
    let mizzix = scenario.add_real_card(P0, "Mizzix's Mastery", Zone::Hand, &db);
    let spoils = {
        let mut builder = scenario.add_spell_to_graveyard(P0, SPOILS, true);
        builder.from_oracle_text(SPOILS_OF_THE_VAULT_ORACLE);
        builder.id()
    };
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.deck_pools.push(PlayerDeckPool {
            player: P0,
            current_main: Arc::new(vec![spoils_entry.clone(), deck_entry(&db, "Swamp", 3)]),
            ..Default::default()
        });
        state.all_card_names = [SPOILS, "Swamp"]
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
            .into();
    }

    // Keying positive control: the deck lists two, the graveyard Spoils is
    // public and the library Spoils is hidden, so both loops leave exactly one.
    // This proves the graveyard card keys match the deck entry.
    assert_eq!(
        spoils_left_by_both_loops(runner.state(), &spoils_entry.card),
        (1, 1),
        "reach: before the cast, both loops subtract the graveyard Spoils from the deck's two"
    );

    let card_id = runner.state().objects[&mizzix].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mizzix,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("reach: Mizzix's Mastery can be cast");
    // Target the graveyard Spoils, let Mastery resolve, and cast the copy.
    let copy_on_stack = |state: &GameState| {
        state.stack.iter().find_map(|entry| {
            matches!(entry.kind, StackEntryKind::Spell { .. })
                .then_some(entry.source_id)
                .filter(|id| state.objects[id].is_copy)
        })
    };
    let mut copy = None;
    for _ in 0..20 {
        let state = runner.state();
        if let Some(found) = copy_on_stack(state) {
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                copy = Some(found);
                break;
            }
        }
        let action = match &state.waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Object(spoils)),
            },
            // Accept casting the copy: pick the offered Spoils of the Vault.
            WaitingFor::ChooseFromZoneChoice { cards, .. } => GameAction::SelectCards {
                cards: cards
                    .iter()
                    .copied()
                    .filter(|id| state.objects[id].name == SPOILS)
                    .collect(),
            },
            // Mizzix's Mastery cast for its printed cost, not overloaded.
            WaitingFor::CastingVariantChoice { options, .. } => GameAction::ChooseCastingVariant {
                index: options
                    .iter()
                    .position(|option| {
                        option.variant == engine::types::game_state::CastingVariant::Normal
                    })
                    .expect("reach: the printed cast is offered"),
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("reach: unexpected prompt while casting the copy: {other:?}"),
        };
        runner.act(action).expect("reach: the step is legal");
    }
    let copy = copy.expect("reach: a cast copy of Spoils of the Vault waits on the stack");
    let state = runner.state();
    assert!(
        state.objects[&spoils].zone == Zone::Exile
            && !state.objects[&copy].is_token
            && state.objects[&copy].is_copy,
        "reach: the graveyard Spoils is exiled and its nontoken copy is on the stack"
    );
    assert_eq!(
        spoils_left_by_both_loops(runner.state(), &spoils_entry.card),
        (1, 1),
        "the copy waiting on the stack must not use up the library copy's slot"
    );

    // Both players pass: the copy resolves up to its card-name prompt, its
    // entry parked in `resolving_stack_entry` (CR 608.2n).
    for _ in 0..2 {
        if matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let state = runner.state();
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ) && state
            .resolving_stack_entry
            .as_ref()
            .is_some_and(|entry| entry.source_id == copy),
        "reach: the copy is resolving at its card-name prompt, got {:?}",
        state.waiting_for
    );
    assert_eq!(
        spoils_left_by_both_loops(state, &spoils_entry.card),
        (1, 1),
        "the resolving copy must not use up the library copy's slot"
    );
    // Spoils exiles nothing before it reveals, so a name still in the library is always found.
    assert!(
        name_score(state, SPOILS) > name_score(state, "Lightning Bolt"),
        "Spoils must score a name still in the library above an absent one"
    );
}
