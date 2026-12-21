//! CR 509.4 + CR 614.1a + CR 614.6: a Mirror Match copy whose creation pauses
//! on an optional token replacement still enters blocking its attacker and is
//! still exiled at end of combat after the replacement is answered.
//!
//! Oracle text verified against the committed MTGJSON-subset fixture:
//! - `tests/fixtures/integration_cards/m.jsonl:343` — Mirror Match:
//!   "Cast this spell only during the declare blockers step.\nFor each creature
//!   attacking you or a planeswalker you control, create a token that's a copy
//!   of that creature and that's blocking that creature. Exile those tokens at
//!   end of combat."
//! - `tests/fixtures/integration_cards/j.jsonl:81` — Jinnie Fay, Jetmir's
//!   Second: "If you would create one or more tokens, you may instead create
//!   that many 2/2 green Cat creature tokens with haste or that many 3/1 green
//!   Dog creature tokens with vigilance." Its ruling: "Anything else specified
//!   in the effect creating the tokens (such as tapped, attacking, ... or
//!   'Exile that token at end of combat') still applies."
//! - `tests/fixtures/integration_cards/y.jsonl:28` — Yoked Ox: vanilla 0/4
//!   creature (no abilities, can attack); `oracle_text` is null.
//! - `tests/fixtures/integration_cards/p.jsonl:177` — Phyrexian Walker:
//!   vanilla 0/3 artifact creature (no abilities, can attack); `oracle_text`
//!   is null.
//!
//! CR 509.4, 509.4a, 506.3e, 614.1a, 614.6, 603.7a and 608.2c verified against docs/MagicCompRules.txt.
//!
//! Scope matrix covered here: the ordinary replacement-free resolution for one
//! and two attackers, replacement declined, accepted Cat, accepted Dog (3/1
//! vigilance), an earlier token effect's ledger, two attackers under one pause,
//! an attacker removed from combat during the pause, and an attacker attacking
//! a planeswalker controlled by the caster.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::effects::remove_from_combat::remove_object_from_combat;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const JINNIE_FAY: &str = "Jinnie Fay, Jetmir's Second";
const MIRROR_MATCH: &str = "Mirror Match";
const ATTACKER_NAME: &str = "Yoked Ox";
const SECOND_ATTACKER_NAME: &str = "Phyrexian Walker";

#[derive(Clone, Copy, Debug)]
enum Answer {
    Decline,
    AcceptCat,
    AcceptDog,
}

/// Declare `attacks` attacking P0's side, declare no blockers, and pass
/// priority until P0 (the defending player) has priority in the declare
/// blockers step.
fn reach_caster_priority_in_declare_blockers(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
) {
    runner.advance_to_combat();
    runner
        .declare_attackers(attacks)
        .expect("P1's attacker(s) are declared attacking P0");
    let mut declared_blockers = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } if !declared_blockers => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: Vec::new(),
                    })
                    .expect("P0 declares no blockers");
                declared_blockers = true;
            }
            // A defender with no legal blocker has no declaration to make;
            // the engine skips the DeclareBlockers prompt and opens the step
            // directly at priority, so P0 holding priority in the step is the
            // cast window whether or not a declaration was offered.
            WaitingFor::Priority { player }
                if player == P0 && runner.state().phase == Phase::DeclareBlockers =>
            {
                return;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority toward P0's declare-blockers window");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order combat triggers");
            }
            other => panic!("unexpected prompt before P0's cast window: {other:?}"),
        }
    }
    panic!("P0 never received priority in the declare blockers step");
}

/// Activate P0's Islands and cast Mirror Match through the production cast
/// pipeline, resolving to the first replacement prompt it surfaces.
fn activate_islands_and_cast_mirror_match(
    runner: &mut GameRunner,
    mirror: ObjectId,
    islands: &[ObjectId],
) {
    for island in islands {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *island,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Island for blue mana");
    }
    let _outcome = runner.cast(mirror).resolve();
}

struct JinnieCandidates {
    accept: usize,
    decline: usize,
}

fn expect_jinnie_optional_prompt(runner: &GameRunner, jinnie: ObjectId) -> JinnieCandidates {
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Jinnie Fay's optional replacement prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the token's creator answers Jinnie Fay");
    assert_eq!(
        kind,
        ReplacementChoiceKind::OptionalBranch,
        "Jinnie Fay offers accept/decline, got {candidates:?}"
    );
    assert_eq!(candidates.len(), 2, "accept + decline, got {candidates:?}");
    let accept = candidates
        .iter()
        .position(|candidate| candidate.source_id == jinnie)
        .unwrap_or_else(|| panic!("Jinnie Fay's accept candidate missing: {candidates:?}"));
    let decline = candidates
        .iter()
        .position(|candidate| candidate.description == "Decline")
        .unwrap_or_else(|| panic!("Decline candidate missing: {candidates:?}"));
    JinnieCandidates { accept, decline }
}

fn answer_jinnie_prompt(runner: &mut GameRunner, jinnie: ObjectId, answer: Answer) {
    let candidates = expect_jinnie_optional_prompt(runner, jinnie);
    let index = match answer {
        Answer::Decline => candidates.decline,
        Answer::AcceptCat | Answer::AcceptDog => candidates.accept,
    };
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("answer Jinnie Fay's replacement");
    let branch = match answer {
        Answer::Decline => return,
        Answer::AcceptCat => 0,
        Answer::AcceptDog => 1,
    };
    match runner.state().waiting_for.clone() {
        WaitingFor::ChooseOneOfBranch {
            player, branches, ..
        } => {
            assert_eq!(player, P0, "P0 chooses the substitute");
            assert_eq!(branches.len(), 2, "Jinnie offers Cat or Dog");
        }
        other => panic!("accepting Jinnie Fay must ask Cat or Dog, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseBranch { index: branch })
        .expect("choose the Cat or Dog branch");
}

/// Answer every Jinnie Fay optional prompt the resolution surfaces and pass
/// priority until Mirror Match has finished with an empty stack.
fn answer_jinnie_prompts_and_settle(
    runner: &mut GameRunner,
    jinnie: ObjectId,
    answer: Answer,
) -> usize {
    let mut prompts = 0usize;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => {
                answer_jinnie_prompt(runner, jinnie, answer);
                prompts += 1;
            }
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty() =>
            {
                return prompts;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Mirror Match finishes");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order trigger(s)");
            }
            other => panic!("unexpected prompt after Jinnie Fay's answer: {other:?}"),
        }
    }
    panic!("Mirror Match did not settle to empty stack and Priority");
}

fn has_token_controlled_by(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.controller == player
        })
        .collect()
}

fn only_token_controlled_by(runner: &GameRunner, player: PlayerId, context: &str) -> ObjectId {
    let tokens = has_token_controlled_by(runner, player);
    match tokens.as_slice() {
        [token] => *token,
        other => panic!("{context}: expected exactly one token, got {other:?}"),
    }
}

fn assert_blocking(runner: &GameRunner, blocker: ObjectId, attacker: ObjectId, context: &str) {
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must still be active");
    assert_eq!(
        combat.blocker_to_attacker.get(&blocker).map(Vec::as_slice),
        Some(&[attacker][..]),
        "{context}: the entering token blocks its attacker"
    );
    assert_eq!(
        combat.blocker_assignments.get(&attacker).map(Vec::as_slice),
        Some(&[blocker][..]),
        "{context}: the attacker's blocker list names the entering token"
    );
    let attacker_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == attacker)
        .unwrap_or_else(|| panic!("{context}: attacker is still in combat"));
    assert!(
        attacker_info.blocked,
        "{context}: the attacker is blocked by the entering token"
    );
}

/// CR 509.4 + CR 506.3e: with no replacement effect in play Mirror Match
/// resolves synchronously. The spell is in the graveyard, no prompt or
/// resolution frame remains, and the active player P1 holds priority.
fn assert_mirror_match_resolved_without_pause(
    runner: &GameRunner,
    mirror: ObjectId,
    context: &str,
) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "{context}: no prompt may remain and P1 must hold priority, got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "{context}: the stack must be empty");
    assert!(
        state.resolution_stack.is_empty(),
        "{context}: no resolution frame may remain"
    );
    assert!(
        state.active_ability_continuation().is_none(),
        "{context}: no ability continuation may remain live"
    );
    assert!(
        state.active_copy_token().is_none(),
        "{context}: no copy-token owner may remain parked"
    );
    assert!(
        state.pending_replacement.is_none(),
        "{context}: no replacement may remain parked"
    );
    assert_eq!(
        state.objects[&mirror].zone,
        Zone::Graveyard,
        "{context}: Mirror Match must finish resolving in the graveyard"
    );
}

fn collect_exile_events(events: &[GameEvent], exiled: &mut Vec<ObjectId>) {
    for event in events {
        if let GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Battlefield),
            to: Zone::Exile,
            ..
        } = event
        {
            exiled.push(*object_id);
        }
    }
}

/// CR 614.1a + CR 614.6 + Mirror Match's text: advance through the remaining
/// combat steps to the postcombat main phase, returning every object that left
/// the battlefield for exile on the way.
fn advance_to_postcombat_main_collecting_exile(runner: &mut GameRunner) -> Vec<ObjectId> {
    let mut exiled = Vec::new();
    for _ in 0..128 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                let events = runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward end of combat")
                    .events;
                collect_exile_events(&events, &mut exiled);
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                let events = runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order end-of-combat triggers")
                    .events;
                collect_exile_events(&events, &mut exiled);
            }
            other => panic!("unexpected prompt on the way to end of combat: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "combat must reach the postcombat main phase"
    );
    exiled
}

#[test]
fn mirror_match_copy_enters_blocking_and_is_exiled_after_jinnie_fay_pause() {
    for answer in [Answer::Decline, Answer::AcceptCat, Answer::AcceptDog] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // P1 attacks P0 with a 0-power creature so combat damage leaves both the
        // original and the blocking token alive until the end-of-combat exile.
        let attacker = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
        let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
        let islands: Vec<ObjectId> = (0..6)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
            .collect();

        let mut runner = scenario.build();
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

        reach_caster_priority_in_declare_blockers(
            &mut runner,
            &[(attacker, AttackTarget::Player(P0))],
        );
        activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);

        // Cast Mirror Match through the production cast pipeline and answer
        // Jinnie Fay's optional replacement prompt.
        let prompts = answer_jinnie_prompts_and_settle(&mut runner, jinnie, answer);
        let context = format!("{answer:?}");
        assert_eq!(
            prompts, 1,
            "{context}: one Jinnie Fay optional prompt for the single copy"
        );
        assert_eq!(
            runner.state().objects[&mirror].zone,
            Zone::Graveyard,
            "{context}: Mirror Match must finish resolving"
        );
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().resolution_stack.is_empty());

        let copy = only_token_controlled_by(&runner, P0, &context);
        let copy_object = &runner.state().objects[&copy];
        assert!(copy_object.is_token);
        assert_eq!(copy_object.controller, P0);
        match answer {
            Answer::Decline => {
                assert_eq!(
                    copy_object.name, ATTACKER_NAME,
                    "{context}: declining keeps the copy of the attacking creature"
                );
                assert_eq!(copy_object.power(Reader::Outside), Some(0));
                assert_eq!(copy_object.toughness(Reader::Outside), Some(4));
            }
            Answer::AcceptCat | Answer::AcceptDog => {
                let (name, power, toughness, keyword, absent) = match answer {
                    Answer::AcceptCat => ("Cat", 2, 2, Keyword::Haste, Keyword::Vigilance),
                    Answer::AcceptDog => ("Dog", 3, 1, Keyword::Vigilance, Keyword::Haste),
                    Answer::Decline => unreachable!(),
                };
                assert_eq!(
                    copy_object.name, name,
                    "{context}: accepting Jinnie Fay creates the {name} substitute"
                );
                assert!(
                    copy_object
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == name),
                    "{context}: the token must have the {name} subtype, got {:?}",
                    copy_object.card_types.subtypes
                );
                assert_eq!(copy_object.power(Reader::Outside), Some(power));
                assert_eq!(copy_object.toughness(Reader::Outside), Some(toughness));
                assert!(
                    copy_object.keywords.contains(&keyword),
                    "{context}: the {name} has its keyword, got {:?}",
                    copy_object.keywords
                );
                assert!(
                    !copy_object.keywords.contains(&absent),
                    "{context}: the {name} lacks the other branch's keyword, got {:?}",
                    copy_object.keywords
                );
                assert!(
                    copy_object
                        .card_types
                        .core_types
                        .contains(&CoreType::Creature),
                    "{context}: the {name} is a creature"
                );
            }
        }

        // CR 509.4 + CR 614.1a + CR 614.6: the copy enters blocking the
        // attacker it was created against, whether Jinnie Fay was declined or
        // replaced the copy with a Cat/Dog (its ruling keeps entry state
        // specified by the creating effect).
        assert_blocking(&runner, copy, attacker, &context);

        // CR 614.1a + CR 614.6 + Mirror Match's text: "Exile those tokens at
        // end of combat" exiles the created copy/Cat/Dog even after the pause.
        let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
        assert_eq!(
            exiled,
            vec![copy],
            "{context}: Mirror Match's end-of-combat delayed trigger must exile only its token"
        );
    }
}

/// CR 608.2c + CR 603.7a: Mirror Match's "those tokens" must name only the
/// tokens its own creation made, never an earlier effect's ids still sitting
/// in the shared `last_created_token_ids` ledger when Jinnie Fay pauses it.
#[test]
fn mirror_match_exiles_only_its_copy_after_earlier_token_creation() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let raise = scenario.add_real_card(P1, "Raise the Alarm", Zone::Hand, db);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let plains: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_basic_land(P1, ManaColor::White))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    for plain in &plains {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *plain,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Plains for white mana");
    }
    let _outcome = runner.cast(raise).resolve();
    let earlier_tokens = has_token_controlled_by(&runner, P1);
    assert_eq!(
        earlier_tokens.len(),
        2,
        "Raise the Alarm creates two Soldiers"
    );
    assert_eq!(
        runner.state().objects[&raise].zone,
        Zone::Graveyard,
        "Raise the Alarm must resolve before Mirror Match"
    );
    for token in &earlier_tokens {
        assert!(
            runner.state().last_created_token_ids.contains(token),
            "precondition: the earlier effect's token {token:?} is in the shared ledger"
        );
    }

    reach_caster_priority_in_declare_blockers(&mut runner, &[(attacker, AttackTarget::Player(P0))]);
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    let prompts = answer_jinnie_prompts_and_settle(&mut runner, jinnie, Answer::Decline);
    assert_eq!(prompts, 1, "one Jinnie Fay optional prompt for the copy");

    let copy = only_token_controlled_by(&runner, P0, "earlier token ledger");
    assert_eq!(
        runner.state().objects[&copy].name,
        ATTACKER_NAME,
        "declining keeps the copy of the attacking creature"
    );
    assert_blocking(&runner, copy, attacker, "earlier token ledger");

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_eq!(
        exiled,
        vec![copy],
        "only Mirror Match's own copy may be exiled at end of combat"
    );
    for token in &earlier_tokens {
        assert_eq!(
            runner.state().objects[token].zone,
            Zone::Battlefield,
            "the unrelated earlier token {token:?} must remain on the battlefield"
        );
    }
}

/// CR 509.4 + CR 614.1a + CR 614.6: two attackers' copies share one paused
/// creation and each copy enters blocking its own original, then both are
/// exiled at end of combat.
#[test]
fn mirror_match_two_attackers_each_block_their_own_attacker_and_are_exiled() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    reach_caster_priority_in_declare_blockers(
        &mut runner,
        &[
            (attacker_a, AttackTarget::Player(P0)),
            (attacker_b, AttackTarget::Player(P0)),
        ],
    );
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    // Both attackers' copy batches ride one compound CreateToken event, so
    // Jinnie Fay's "one or more tokens" replacement is surfaced once before the
    // stack settles: one parked owner covering every attacker. A per-attacker
    // drive would surface one prompt per copy and fail this assertion.
    let prompts = answer_jinnie_prompts_and_settle(&mut runner, jinnie, Answer::Decline);
    assert_eq!(
        prompts, 1,
        "one Jinnie Fay prompt for the single compound two-copy creation"
    );
    assert_eq!(
        runner.state().objects[&mirror].zone,
        Zone::Graveyard,
        "Mirror Match must finish resolving"
    );
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        2,
        "one copy token per attacker must enter, got {tokens:?}"
    );
    for (attacker, name, toughness) in [
        (attacker_a, ATTACKER_NAME, 4),
        (attacker_b, SECOND_ATTACKER_NAME, 3),
    ] {
        let copy = tokens
            .iter()
            .copied()
            .find(|token| runner.state().objects[token].name.as_str() == name)
            .unwrap_or_else(|| panic!("missing copy of {name} in {tokens:?}"));
        let object = &runner.state().objects[&copy];
        assert!(object.is_token);
        assert_eq!(object.controller, P0);
        assert_eq!(object.power(Reader::Outside), Some(0), "{name}: power");
        assert_eq!(
            object.toughness(Reader::Outside),
            Some(toughness),
            "{name}: toughness"
        );
        assert_blocking(&runner, copy, attacker, name);
    }

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    let mut expected = tokens;
    expected.sort();
    let mut actual = exiled;
    actual.sort();
    assert_eq!(
        actual, expected,
        "both copies, and only both copies, must be exiled at end of combat"
    );
}

/// CR 509.4a + CR 614.1a: removing the attacker from combat during Jinnie
/// Fay's pause leaves the declined copy entering unblocked; Mirror Match's
/// delayed trigger still exiles the copy at end of combat. Removing a creature
/// from combat is a real engine action (`remove_object_from_combat`), used as
/// a scenario step here because no player receives priority during a
/// replacement-choice prompt.
#[test]
fn mirror_match_removed_attacker_copy_enters_unblocked_and_is_still_exiled() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    reach_caster_priority_in_declare_blockers(&mut runner, &[(attacker, AttackTarget::Player(P0))]);
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    // The pause is live: remove the attacker from combat before answering.
    let _ = expect_jinnie_optional_prompt(&runner, jinnie);
    assert!(
        remove_object_from_combat(runner.state_mut(), attacker),
        "the attacker must be in combat before the scenario step removes it"
    );
    let prompts = answer_jinnie_prompts_and_settle(&mut runner, jinnie, Answer::Decline);
    assert_eq!(prompts, 1, "one Jinnie Fay optional prompt for the copy");

    let copy = only_token_controlled_by(&runner, P0, "removed attacker");
    let copy_object = &runner.state().objects[&copy];
    assert_eq!(copy_object.name, ATTACKER_NAME);
    assert_eq!(copy_object.power(Reader::Outside), Some(0));
    assert_eq!(copy_object.toughness(Reader::Outside), Some(4));

    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat remains active until the end of combat step");
    assert!(
        !combat.blocker_to_attacker.contains_key(&copy),
        "CR 509.4a: a copy of an attacker removed from combat enters unblocked"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&attacker)
            .is_none_or(|blockers| !blockers.contains(&copy)),
        "the removed attacker must not gain a blocking copy"
    );
    assert!(
        combat
            .attackers
            .iter()
            .all(|info| info.object_id != attacker),
        "scenario step removed the attacker from combat"
    );
    assert_eq!(
        runner.state().objects[&attacker].zone,
        Zone::Battlefield,
        "removal from combat does not move the attacker out of the battlefield"
    );

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_eq!(
        exiled,
        vec![copy],
        "the unblocked copy is still exiled by Mirror Match's end-of-combat trigger"
    );
}

/// CR 509.4 + CR 614.1a + CR 614.6: an attacker attacking a planeswalker P0
/// controls is matched by Mirror Match, and the copy P0 controls enters
/// blocking it because the planeswalker's controller is the defending player.
#[test]
fn mirror_match_copy_blocks_attacker_attacking_planeswalker_after_pause() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let planeswalker = scenario.add_real_card(P0, "Jace Beleren", Zone::Battlefield, db);
    let attacker = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    reach_caster_priority_in_declare_blockers(
        &mut runner,
        &[(attacker, AttackTarget::Planeswalker(planeswalker))],
    );
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    let prompts = answer_jinnie_prompts_and_settle(&mut runner, jinnie, Answer::Decline);
    assert_eq!(prompts, 1, "one Jinnie Fay optional prompt for the copy");

    let copy = only_token_controlled_by(&runner, P0, "planeswalker attacker");
    assert_eq!(runner.state().objects[&copy].name, ATTACKER_NAME);
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must still be active");
    let attacker_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == attacker)
        .expect("attacker attacking the planeswalker is still in combat");
    assert_eq!(
        attacker_info.attack_target,
        AttackTarget::Planeswalker(planeswalker),
        "the attacker must be attacking P0's planeswalker"
    );
    assert_eq!(
        attacker_info.defending_player, P0,
        "the planeswalker's controller is the defending player"
    );
    assert_blocking(&runner, copy, attacker, "planeswalker attacker");

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_eq!(
        exiled,
        vec![copy],
        "the blocking copy is exiled at end of combat"
    );
    assert_eq!(
        runner.state().objects[&planeswalker].zone,
        Zone::Battlefield,
        "the 0-power attacker deals no combat damage to the planeswalker"
    );
}

/// CR 509.4 + CR 506.3e + CR 614.1a + CR 614.6: without a replacement effect
/// Mirror Match resolves and puts its copy onto the battlefield blocking the
/// attacker, leaves the spell in the graveyard with nothing parked, and exiles
/// the copy at end of combat.
#[test]
fn mirror_match_without_replacement_one_attacker_copy_blocks_and_finishes() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    reach_caster_priority_in_declare_blockers(&mut runner, &[(attacker, AttackTarget::Player(P0))]);
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    assert_mirror_match_resolved_without_pause(&runner, mirror, "one attacker");

    let copy = only_token_controlled_by(&runner, P0, "one attacker");
    let copy_object = &runner.state().objects[&copy];
    assert!(copy_object.is_token, "one attacker: the copy is a token");
    assert_eq!(
        copy_object.controller, P0,
        "one attacker: P0 controls the copy"
    );
    assert_eq!(
        copy_object.name, ATTACKER_NAME,
        "one attacker: the copy copies the attacker"
    );
    assert_eq!(
        copy_object.power(Reader::Outside),
        Some(0),
        "one attacker: power"
    );
    assert_eq!(
        copy_object.toughness(Reader::Outside),
        Some(4),
        "one attacker: toughness"
    );
    assert_blocking(&runner, copy, attacker, "one attacker");

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_eq!(
        exiled,
        vec![copy],
        "one attacker: Mirror Match exiles only its blocking copy at end of combat"
    );
}

/// CR 509.4 + CR 506.3e + CR 614.1a + CR 614.6: without a replacement effect
/// one Mirror Match creates one copy per attacker, each copy blocks its own
/// attacker, the spell leaves the stack with nothing parked, and both copies
/// are exiled at end of combat.
#[test]
fn mirror_match_without_replacement_two_attackers_each_copy_blocks_its_own() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    reach_caster_priority_in_declare_blockers(
        &mut runner,
        &[
            (attacker_a, AttackTarget::Player(P0)),
            (attacker_b, AttackTarget::Player(P0)),
        ],
    );
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    assert_mirror_match_resolved_without_pause(&runner, mirror, "two attackers");

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        2,
        "two attackers: one copy per attacker, got {tokens:?}"
    );
    let mut copies = Vec::new();
    for (attacker, name, toughness) in [
        (attacker_a, ATTACKER_NAME, 4),
        (attacker_b, SECOND_ATTACKER_NAME, 3),
    ] {
        let copy = tokens
            .iter()
            .copied()
            .find(|token| runner.state().objects[token].name.as_str() == name)
            .unwrap_or_else(|| panic!("two attackers: missing copy of {name} in {tokens:?}"));
        let object = &runner.state().objects[&copy];
        assert!(object.is_token, "{name}: the copy is a token");
        assert_eq!(object.controller, P0, "{name}: P0 controls the copy");
        assert_eq!(object.power(Reader::Outside), Some(0), "{name}: power");
        assert_eq!(
            object.toughness(Reader::Outside),
            Some(toughness),
            "{name}: toughness"
        );
        assert_blocking(&runner, copy, attacker, name);
        copies.push(copy);
    }

    let mut exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    exiled.sort();
    copies.sort();
    assert_eq!(
        exiled, copies,
        "two attackers: Mirror Match exiles both blocking copies and nothing else at end of combat"
    );
}
