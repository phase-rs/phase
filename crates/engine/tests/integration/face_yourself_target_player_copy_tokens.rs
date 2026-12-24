//! FRA Face Yourself runtime coverage for the stale confirmed-misparse hold
//! release. The `face yourself` row in
//! `crates/phase-ast/data/confirmed-misparses.toml` was a stale `target_wrong`
//! hold: the verbatim Oracle text already parses and resolves through the
//! existing copy-token and phase-trigger seams.
//!
//! Verbatim Oracle text (MTGJSON AtomicCards 5.3.0+20261217):
//!
//! > For each creature target player controls, create a token that's a copy of
//! > that creature, except it has haste and "At the beginning of the end step,
//! > if you don't control a planeswalker, sacrifice this token."
//!
//! CR references (verified against docs/MagicCompRules.txt):
//! - CR 115.1: targets are chosen as part of putting the spell on the stack.
//! - CR 608.2h: the affected creature set is read when the effect is applied.
//! - CR 111.1 + CR 111.2: the creating player owns and controls each token.
//! - CR 707.2: a copy acquires the copied object's copiable values.
//! - CR 707.9a: an "except" ability becomes part of the copy's copiable values.
//! - CR 702.10: haste is a static ability.
//! - CR 603.2b: "at the beginning of" abilities trigger as the step begins.
//! - CR 603.4: an intervening "if" is checked at trigger and at resolution.
//! - CR 109.5: "you" in the granted trigger refers to the token's controller.
//! - CR 111.7 + CR 704.5d: a token outside the battlefield ceases to exist.

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
// Verbatim MTGJSON AtomicCards 5.3.0+20261217 Oracle text.
const FACE_YOURSELF: &str =
    "For each creature target player controls, create a token that's a copy of that creature, except it has haste and \"At the beginning of the end step, if you don't control a planeswalker, sacrifice this token.\"";

/// Cast Face Yourself targeting P1 on a three-player board with creatures
/// controlled by every player, a P1 noncreature artifact, and an optional Test
/// Walker owned by `planeswalker_owner`. Returns the resolved runner, the two
/// token ids created for P1's creatures, and the ids of all non-token
/// permanents (including the optional Test Walker).
fn cast_face_yourself(
    planeswalker_owner: Option<PlayerId>,
) -> (GameRunner, Vec<ObjectId>, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(3, 73);
    // Cast in the post-combat main phase so advancing to the end step does not
    // stop at the declare-attackers turn-based action (CR 508.1).
    scenario.at_phase(Phase::PostCombatMain);

    let own_bear = scenario.add_creature(P0, "Own Bear", 4, 4).id();
    let copied_bear = scenario.add_creature(P1, "Copied Bear", 2, 2).id();
    let copied_giant = scenario.add_creature(P1, "Copied Giant", 3, 3).id();
    let test_relic = scenario.add_artifact_from_oracle(P1, "Test Relic", "").id();
    let third_bear = scenario.add_creature(P2, "Third Bear", 5, 5).id();
    let mut originals = vec![own_bear, copied_bear, copied_giant, test_relic, third_bear];
    if let Some(owner) = planeswalker_owner {
        let walker = scenario
            .add_planeswalker_from_oracle(owner, "Test Walker", "Jace", 3, "")
            .id();
        originals.push(walker);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Face Yourself", false, FACE_YOURSELF)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_player(P1).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Face Yourself must finish resolving to priority, got {:?}",
        outcome.final_waiting_for()
    );

    let state = outcome.state();
    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.is_token)
        .collect();
    assert_eq!(
        tokens.len(),
        2,
        "CR 608.2h: exactly one token per creature target player P1 controls, got {:?}",
        tokens.iter().map(|o| o.name.as_str()).collect::<Vec<_>>()
    );
    for token in &tokens {
        // CR 111.2: The player who creates a token is its owner. The token
        // enters the battlefield under that player's control.
        assert_eq!(
            token.controller, P0,
            "CR 111.2: P0 controls every token created by its Face Yourself"
        );
        assert_eq!(
            token.owner, P0,
            "CR 111.2: P0 owns every token created by its Face Yourself"
        );
        // CR 707.9a + CR 702.10: the "except it has haste" copy exception adds
        // haste to the copy's copiable values; haste is a static ability.
        assert!(
            object_has_effective_keyword_kind(state, token.id, KeywordKind::Haste),
            "CR 707.9a + CR 702.10: {} must gain haste from the except clause",
            token.name
        );
    }
    let mut copied: Vec<_> = tokens
        .iter()
        .map(|o| {
            (
                o.name.as_str(),
                o.power(Reader::Outside),
                o.toughness(Reader::Outside),
            )
        })
        .collect();
    copied.sort();
    // CR 707.2: each token copies the copiable values of a P1 creature.
    assert_eq!(
        copied,
        vec![
            ("Copied Bear", Some(2), Some(2)),
            ("Copied Giant", Some(3), Some(3))
        ],
        "CR 608.2h + CR 707.2: copy exactly P1's creatures with their copiable values"
    );
    for excluded in ["Own Bear", "Third Bear", "Test Relic", "Test Walker"] {
        // CR 608.2h: only creatures controlled by the chosen target player are
        // copied, so P0/P2 creatures and a noncreature artifact are excluded.
        assert!(
            !tokens.iter().any(|o| o.name.as_str() == excluded),
            "CR 608.2h: {excluded} must not be copied (not a P1 creature)"
        );
    }
    for &id in &originals {
        assert!(
            state.battlefield.contains(&id),
            "the original permanent {:?} must remain on the battlefield",
            state.objects.get(&id).map(|o| o.name.as_str())
        );
    }

    let token_ids = tokens.iter().map(|o| o.id).collect();
    (runner, token_ids, originals)
}

/// CR 603.2b + CR 603.4 + CR 111.7 + CR 704.5d: with no planeswalker on the
/// battlefield, each token's granted "At the beginning of the end step, if you
/// don't control a planeswalker, sacrifice this token." ability triggers at the
/// beginning of the end step and sacrifices the token.
#[test]
fn face_yourself_copies_each_creature_target_player_controls_with_haste_then_sacrifices_at_end_step(
) {
    let (mut runner, tokens, originals) = cast_face_yourself(None);
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        state.phase,
        Phase::End,
        "the end step must have begun (CR 513.1)"
    );
    assert!(
        state.stack.is_empty(),
        "the granted end-step triggers must finish resolving"
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { .. }),
        "after the end-step triggers resolve the game must stop at priority, got {:?}",
        state.waiting_for
    );
    for &token in &tokens {
        // CR 603.2b + CR 603.4: the "at the beginning of the end step" trigger
        // fires and its intervening-if is true because P0 controls no
        // planeswalker, so the token is sacrificed.
        assert!(
            !state.battlefield.contains(&token),
            "CR 603.2b + CR 603.4: the token must be sacrificed when its controller controls no planeswalker"
        );
        // CR 111.7 + CR 704.5d: a token in a zone other than the battlefield
        // ceases to exist, so it must not remain a battlefield object.
        assert!(
            state
                .objects
                .get(&token)
                .is_none_or(|o| o.zone != Zone::Battlefield),
            "CR 111.7 + CR 704.5d: the sacrificed token must not remain a battlefield object"
        );
    }
    for &original in &originals {
        assert!(
            state.battlefield.contains(&original),
            "the original permanents must survive the end-step sacrifice"
        );
    }
}

/// CR 603.4 + CR 109.5: "you" in the granted trigger refers to the token's
/// controller P0; with P0 controlling a planeswalker the intervening-if is
/// false and the tokens survive the end step.
#[test]
fn face_yourself_tokens_survive_end_step_when_caster_controls_a_planeswalker() {
    let (mut runner, tokens, _) = cast_face_yourself(Some(P0));
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        state.phase,
        Phase::End,
        "the end step must have begun (CR 513.1)"
    );
    assert!(
        state.stack.is_empty(),
        "the end step must settle at an empty stack while P0 controls a planeswalker"
    );
    assert!(
        matches!(&state.waiting_for, WaitingFor::Priority { .. }),
        "after the end step begins the game must stop at priority, got {:?}",
        state.waiting_for
    );
    for &token in &tokens {
        // CR 603.4 + CR 109.5: P0 controls Test Walker, so "you don't control a
        // planeswalker" is false for P0's token and the trigger does not fire.
        assert!(
            state.battlefield.contains(&token),
            "CR 603.4 + CR 109.5: P0's Test Walker must keep P0's token on the battlefield"
        );
        assert_eq!(state.objects[&token].controller, P0);
    }
    let walkers: Vec<_> = state
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.name == "Test Walker")
        .collect();
    assert_eq!(
        walkers.len(),
        1,
        "P0's Test Walker must remain on the battlefield"
    );
    assert_eq!(walkers[0].controller, P0);
}

/// CR 109.5: "you" in the granted trigger refers to the controller of the
/// token/triggered ability (P0), not the spell's target player P1 and not the
/// third player P2. A planeswalker controlled only by P1 or P2 does not satisfy
/// the condition, so the tokens are sacrificed at the end step.
#[test]
fn face_yourself_sacrifices_tokens_when_only_non_caster_controls_planeswalker() {
    for owner in [P1, P2] {
        let (mut runner, tokens, _) = cast_face_yourself(Some(owner));
        runner.advance_to_end_step();
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(
            state.phase,
            Phase::End,
            "the end step must have begun (CR 513.1)"
        );
        assert!(
            state.stack.is_empty(),
            "the granted end-step triggers must finish resolving"
        );
        assert!(
            matches!(&state.waiting_for, WaitingFor::Priority { .. }),
            "after the end-step triggers resolve the game must stop at priority, got {:?}",
            state.waiting_for
        );
        for &token in &tokens {
            // CR 603.4 + CR 109.5: P0 controls no planeswalker, so the
            // intervening-if is true and the token is sacrificed.
            assert!(
                !state.battlefield.contains(&token),
                "CR 603.4 + CR 109.5: P{}'s Test Walker must not save P0's token",
                owner.0
            );
            // CR 111.7 + CR 704.5d: a token outside the battlefield ceases to
            // exist and must not remain a battlefield object.
            assert!(
                state
                    .objects
                    .get(&token)
                    .is_none_or(|o| o.zone != Zone::Battlefield),
                "CR 111.7 + CR 704.5d: the sacrificed token must not remain a battlefield object"
            );
        }
        let walkers: Vec<_> = state
            .objects
            .values()
            .filter(|o| o.zone == Zone::Battlefield && o.name == "Test Walker")
            .collect();
        assert_eq!(
            walkers.len(),
            1,
            "P{}'s Test Walker must remain on the battlefield",
            owner.0
        );
        assert_eq!(walkers[0].controller, owner);
    }
}
