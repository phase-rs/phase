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
//! the `ChooseOption` candidates the AI named "Demonic Consultation" — the one
//! name that can never be in its library while the spell is on the stack.

use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::DeckEntry;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::game_state::{GameState, PlayerDeckPool, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use rand::rngs::SmallRng;
use rand::SeedableRng;
use std::sync::Arc;

use crate::config::{create_config, AiDifficulty, Platform};
use crate::policies::PolicyVerdict;
use crate::search::choose_action;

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
    /// Laboratory Maniac on the battlefield.
    LabManiacInPlay,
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
    let oracle = matches!(payoff, Payoff::OracleOnStack | Payoff::OracleTriggerOnStack)
        .then(|| scenario.add_real_card(P0, ORACLE, Zone::Hand, &db));
    let fblthp = (payoff == Payoff::FblthpOnStack)
        .then(|| scenario.add_real_card(P0, FBLTHP, Zone::Hand, &db));
    if payoff == Payoff::LabManiacInPlay {
        scenario.add_real_card(P0, LAB_MANIAC, Zone::Battlefield, &db);
    }
    scenario.with_mana_pool(
        P0,
        [ManaType::Black, ManaType::Blue, ManaType::Blue]
            .into_iter()
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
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
    if let Some(oracle) = oracle {
        runner.cast(oracle).commit();
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach: Thassa's Oracle waits on the stack"
        );
    }
    if payoff == Payoff::OracleTriggerOnStack {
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
    if let Some(fblthp) = fblthp {
        runner.cast(fblthp).free_cast().commit();
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach: Fblthp waits on the stack"
        );
    }
    (runner, consult, extra)
}

/// [`consultation_board`], then Consultation is cast and resolves up to its
/// card-name prompt.
fn consultation_name_prompt(payoff: Payoff) -> GameState {
    let (mut runner, consult) = consultation_board(payoff);
    let stack_below = runner.state().stack.len();
    let state = runner.cast(consult).resolve().state().clone();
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
    state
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
    use crate::context::AiContext;
    use crate::policies::context::{PolicyContext, SearchDepth};
    use crate::policies::reveal_until_name_choice::RevealUntilNameChoicePolicy;
    use crate::policies::TacticalPolicy;
    use engine::ai_support::AiDecisionContext;

    let candidate = engine::ai_support::candidate_actions(state)
        .into_iter()
        .find(|candidate| pick(&candidate.action))
        .expect("reach: the gated action is a legal candidate");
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
        candidate: &candidate,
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
