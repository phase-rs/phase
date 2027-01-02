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
//! - `tests/fixtures/integration_cards/c.jsonl:259` — Chatterfang, Squirrel
//!   General: "Forestwalk (This creature can't be blocked as long as defending
//!   player controls a Forest.)\nIf one or more tokens would be created under
//!   your control, those tokens plus that many 1/1 green Squirrel creature
//!   tokens are created instead.\n{B}, Sacrifice X Squirrels: Target creature
//!   gets +X/-X until end of turn."
//! - `tests/fixtures/integration_cards/q.jsonl:14` — Queen Allenal of Ruadach:
//!   "If one or more creature tokens would be created under your control,
//!   those tokens plus a 1/1 white Soldier creature token are created instead."
//!   Its ruling: "Anything else specified in the effect creating the tokens
//!   ... applies to both the original tokens and the Soldier."
//! - `tests/fixtures/integration_cards/m.jsonl:567` — Mutavault: "{T}: Add {C}.\n
//!   {1}: This land becomes a 2/2 creature with all creature types until end of
//!   turn. It's still a land." Its Mirror Match ruling (m.jsonl:343): tokens
//!   that are not creatures enter but are not blocking.
//! - `tests/fixtures/integration_cards/p.jsonl:43` — Parallel Lives: "If an
//!   effect would create one or more tokens under your control, it creates
//!   twice that many of those tokens instead."
//! - `tests/fixtures/integration_cards/f.jsonl:298` — Fog: "Prevent all combat
//!   damage that would be dealt this turn."
//! - `tests/fixtures/integration_cards/s.jsonl:216` — Second Harvest: "For each
//!   token you control, create a token that's a copy of that permanent."
//! - Minion of the Wastes: "Trample\nAs this creature enters, pay any amount of
//!   life.\nMinion of the Wastes's power and toughness are each equal to the life
//!   paid as it entered."
//! - Faithful Watchdog: "Vigilance\nThis creature enters with three +1/+1
//!   counters on it."
//! - Mystic Reflection: "Choose target nonlegendary creature. The next time one
//!   or more creatures or planeswalkers enter this turn, they enter as copies of
//!   the chosen creature."
//! - Smuggler's Copter: "Crew 1 (Tap any number of creatures you control with
//!   total power 1 or more: This Vehicle becomes an artifact creature until end
//!   of turn.)"
//!
//! CR 509.4, 509.4a, 506.3a, 506.3e, 614.1a, 614.6, 616.1e, 616.1f, 603.7a,
//! 603.7c, 608.2c, 510.1c, 111.7, 122.6a, 509.3c, 509.3d, 614.5, 614.12,
//! 614.12a, 616.1 and 707.2 verified against docs/MagicCompRules.txt.
//!
//! Scope matrix covered here: the ordinary replacement-free resolution for one
//! and two attackers, replacement declined, accepted Cat, accepted Dog (3/1
//! vigilance), an earlier token effect's ledger, two attackers under one pause,
//! an attacker removed from combat during the pause, an attacker attacking a
//! planeswalker controlled by the caster, two attackers with Chatterfang,
//! Parallel Lives, or Queen Allenal, Chatterfang plus Jinnie Fay ordering,
//! Halving Season with Chatterfang, Jinnie Fay applied before Chatterfang, an
//! animated-land attacker whose copy enters noncreature, and a non-Mirror
//! Second Harvest pin; copies that park on their own entry (a payment or a
//! counter order), alone, two at once, and beside a copy that does not; Mystic
//! Reflection on the copies and on added tokens; and two Chatterfangs.

use crate::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::effects::remove_from_combat::remove_object_from_combat;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, PendingCounterPostAction, PendingTokenBattlefieldEntry, PersistedGameState,
    ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectIncarnationRef;
use engine::types::identifiers::{ObjectId, LEGACY_INCARNATION};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::{CopyTokenSpec, ProposedEvent, TokenBlockingChoice, TokenSpec};
use engine::types::resolution::ResolutionFrame;
use engine::types::zones::Zone;

const CHATTERFANG: &str = "Chatterfang, Squirrel General";
const JINNIE_FAY: &str = "Jinnie Fay, Jetmir's Second";
const MIRROR_MATCH: &str = "Mirror Match";
const QUEEN_ALLENAL: &str = "Queen Allenal of Ruadach";
const HALVING_SEASON: &str = "Halving Season";
const MOONLIT_MEDITATION: &str = "Moonlit Meditation";
const MOONLIT_MEDITATION_ORACLE: &str = "Enchant artifact or creature you control\nThe first time you would create one or more tokens each turn, you may instead create that many tokens that are copies of enchanted permanent.";
const STRIDEHANGAR: &str = "Stridehangar Automaton";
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
            // Smuggler's Copter: "Whenever this Vehicle attacks or blocks, you may
            // draw a card." The loot is not under test.
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the optional attack trigger");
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

/// Activate P0's Islands, cast Mirror Match and drive the cast only through
/// public actions: answer Displacer Kitten's "up to one target nonland permanent
/// you control" with `jace` (its trigger resolves above Mirror Match), then
/// return either Queen Allenal's open `EntryBlockingAttackerChoice` prompt or
/// `None` once Mirror Match has settled to an empty stack and resolution stack.
fn cast_mirror_match_and_blink_jace(
    runner: &mut GameRunner,
    mirror: ObjectId,
    islands: &[ObjectId],
    jace: ObjectId,
) -> Option<(ObjectId, Vec<ObjectId>)> {
    for island in islands {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *island,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Island for blue mana");
    }
    let card_id = runner.state().objects[&mirror].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mirror,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Mirror Match during the declare blockers step");
    let mut chose_blink_target = false;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(jace)),
                    })
                    .expect("target Jace Beleren with Displacer Kitten's trigger");
                chose_blink_target = true;
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            WaitingFor::EntryBlockingAttackerChoice {
                object_id,
                valid_attackers,
                ..
            } => {
                assert!(
                    chose_blink_target,
                    "Displacer Kitten must have targeted and blinked Jace before Mirror Match resolves"
                );
                return Some((object_id, valid_attackers));
            }
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty()
                    && runner.state().objects[&mirror].zone == Zone::Graveyard =>
            {
                assert!(
                    chose_blink_target,
                    "Displacer Kitten must have targeted and blinked Jace before Mirror Match resolves"
                );
                return None;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward Displacer Kitten's trigger and Mirror Match");
            }
            other => {
                panic!("unexpected prompt while blinking Jace through Mirror Match: {other:?}")
            }
        }
    }
    panic!("Mirror Match never reached its blocking prompt or settled");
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

fn token_ids_with_name(runner: &GameRunner, player: PlayerId, name: &str) -> Vec<ObjectId> {
    has_token_controlled_by(runner, player)
        .into_iter()
        .filter(|id| runner.state().objects[id].name == name)
        .collect()
}

fn token_ids_with_subtype(runner: &GameRunner, player: PlayerId, subtype: &str) -> Vec<ObjectId> {
    has_token_controlled_by(runner, player)
        .into_iter()
        .filter(|id| {
            runner.state().objects[id]
                .card_types
                .subtypes
                .iter()
                .any(|got| got == subtype)
        })
        .collect()
}

fn blockers_of(runner: &GameRunner, attacker: ObjectId) -> Vec<ObjectId> {
    let mut blockers = runner
        .state()
        .combat
        .as_ref()
        .and_then(|combat| combat.blocker_assignments.get(&attacker))
        .cloned()
        .unwrap_or_default();
    blockers.sort();
    blockers
}

fn blocking_attackers_of(runner: &GameRunner, blocker: ObjectId) -> Vec<ObjectId> {
    let mut attackers = runner
        .state()
        .combat
        .as_ref()
        .and_then(|combat| combat.blocker_to_attacker.get(&blocker))
        .cloned()
        .unwrap_or_default();
    attackers.sort();
    attackers
}

fn assert_attacker_blocked(runner: &GameRunner, attacker: ObjectId, context: &str) {
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must still be active");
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

/// CR 506.3a: a noncreature token that entered under a blocking instruction is
/// never in the combat's blocker maps.
fn assert_not_blocking(runner: &GameRunner, token: ObjectId, context: &str) {
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must still be active");
    assert!(
        !combat.blocker_to_attacker.contains_key(&token),
        "{context}: a noncreature token is never blocking"
    );
    assert!(
        combat
            .blocker_assignments
            .values()
            .all(|blockers| !blockers.contains(&token)),
        "{context}: a noncreature token never appears as a blocker"
    );
}

fn assert_sorted_sets_equal(actual: &[ObjectId], expected: &[ObjectId], context: &str) {
    let mut actual = actual.to_vec();
    let mut expected = expected.to_vec();
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected, "{context}");
}

fn assert_mirror_match_finished_without_parked_state(
    runner: &GameRunner,
    mirror: ObjectId,
    context: &str,
) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{context}: no prompt may remain, got {:?}",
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

fn pass_priority_to(runner: &mut GameRunner, player: PlayerId, context: &str) {
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { player: current } if current == player => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority toward the caster");
            }
            other => panic!("{context}: expected priority, got {other:?}"),
        }
    }
    panic!("{context}: {player:?} never received priority");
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
    assert_attacker_blocked(runner, attacker, context);
}

/// Jinnie Fay's accepted branch: the token is the 2/2 haste Cat or the 3/1
/// vigilance Dog, never the other branch.
fn assert_jinnie_substitute(runner: &GameRunner, token: ObjectId, answer: Answer, context: &str) {
    let (name, power, toughness, keyword, absent) = match answer {
        Answer::AcceptCat => ("Cat", 2, 2, Keyword::Haste, Keyword::Vigilance),
        Answer::AcceptDog => ("Dog", 3, 1, Keyword::Vigilance, Keyword::Haste),
        Answer::Decline => unreachable!("decline keeps the original token"),
    };
    let object = &runner.state().objects[&token];
    assert!(object.is_token, "{context}: the {name} is a token");
    assert_eq!(object.controller, P0, "{context}: P0 controls the {name}");
    assert_eq!(
        object.name,
        format!("{name} Token"),
        "{context}: accepting Jinnie Fay creates the {name} substitute"
    );
    assert!(
        object
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == name),
        "{context}: the token must have the {name} subtype, got {:?}",
        object.card_types.subtypes
    );
    assert_eq!(
        object.power(Reader::Outside),
        Some(power),
        "{context}: {name} power"
    );
    assert_eq!(
        object.toughness(Reader::Outside),
        Some(toughness),
        "{context}: {name} toughness"
    );
    assert!(
        object.keywords.contains(&keyword),
        "{context}: the {name} has its keyword, got {:?}",
        object.keywords
    );
    assert!(
        !object.keywords.contains(&absent),
        "{context}: the {name} lacks the other branch's keyword, got {:?}",
        object.keywords
    );
    assert!(
        object.card_types.core_types.contains(&CoreType::Creature),
        "{context}: the {name} is a creature"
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

struct OrderAndJinniePrompts {
    order: usize,
    jinnie: usize,
}

/// Answer every replacement prompt the event surfaces: the CR 616.1 ordering of
/// Chatterfang and Jinnie Fay (applying `order_pick` first) and Jinnie Fay's
/// single optional branch prompt, then pass priority until Mirror Match has
/// finished with an empty stack.
fn settle_order_and_jinnie(
    runner: &mut GameRunner,
    jinnie: ObjectId,
    order_pick: &str,
    answer: Answer,
) -> OrderAndJinniePrompts {
    let mut prompts = OrderAndJinniePrompts {
        order: 0,
        jinnie: 0,
    };
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player,
                candidates,
                kind,
                ..
            } => match kind {
                ReplacementChoiceKind::Order => {
                    assert_eq!(player, P0, "P0 orders its own replacements");
                    assert_eq!(
                        candidates.len(),
                        2,
                        "Chatterfang and Jinnie Fay offer an order, got {candidates:?}"
                    );
                    let index = candidates
                        .iter()
                        .position(|candidate| candidate.source_name == order_pick)
                        .unwrap_or_else(|| {
                            panic!("{order_pick} must be offered, got {candidates:?}")
                        });
                    runner
                        .act(GameAction::ChooseReplacement { index })
                        .expect("apply the chosen replacement first");
                    prompts.order += 1;
                }
                ReplacementChoiceKind::OptionalBranch => {
                    assert_eq!(player, P0, "P0 answers Jinnie Fay");
                    answer_jinnie_prompt(runner, jinnie, answer);
                    prompts.jinnie += 1;
                }
                other => panic!("unexpected replacement choice kind {other:?}"),
            },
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
            other => panic!("unexpected prompt while replacements settle: {other:?}"),
        }
    }
    panic!("Mirror Match did not settle to empty stack and Priority");
}

/// Answer every replacement prompt for Chatterfang and Halving Season
/// (applying `order_pick` first), then pass priority until Mirror Match has
/// finished with an empty stack.
fn settle_chatterfang_and_halving(runner: &mut GameRunner, order_pick: &str) -> usize {
    let mut order_prompts = 0;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player,
                candidates,
                kind,
                ..
            } => match kind {
                ReplacementChoiceKind::Order => {
                    assert_eq!(player, P0, "P0 orders its own replacements");
                    assert_eq!(
                        candidates.len(),
                        2,
                        "Chatterfang and Halving Season offer an order, got {candidates:?}"
                    );
                    let index = candidates
                        .iter()
                        .position(|candidate| candidate.source_name == order_pick)
                        .unwrap_or_else(|| {
                            panic!("{order_pick} must be offered, got {candidates:?}")
                        });
                    runner
                        .act(GameAction::ChooseReplacement { index })
                        .expect("apply the chosen replacement first");
                    order_prompts += 1;
                }
                other => panic!("unexpected replacement choice kind {other:?}"),
            },
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty() =>
            {
                return order_prompts;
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
            other => panic!("unexpected prompt while replacements settle: {other:?}"),
        }
    }
    panic!("Mirror Match did not settle to empty stack and Priority");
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
            WaitingFor::AssignCombatDamage {
                total_damage,
                blockers,
                ..
            } => {
                let assignments = blockers
                    .first()
                    .map(|slot| vec![(slot.blocker_id, total_damage)])
                    .unwrap_or_default();
                let events = runner
                    .act(GameAction::AssignCombatDamage {
                        mode: Default::default(),
                        assignments,
                        trample_damage: 0,
                        controller_damage: 0,
                    })
                    .expect("assign all combat damage to the first blocker")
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
                    copy_object.name,
                    format!("{name} Token"),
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
/// exiled at end of combat. Declining keeps the copies; accepting Jinnie Fay
/// yields two Cats (2/2 haste) or two Dogs (3/1 vigilance), one per attacker.
#[test]
fn mirror_match_two_attackers_each_block_their_own_attacker_and_are_exiled() {
    for answer in [Answer::Decline, Answer::AcceptCat, Answer::AcceptDog] {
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
        // Jinnie Fay's "one or more tokens" replacement is surfaced once before
        // the stack settles: one parked owner covering every attacker. A
        // per-attacker drive would surface one prompt per copy and fail this
        // assertion.
        let prompts = answer_jinnie_prompts_and_settle(&mut runner, jinnie, answer);
        let context = format!("{answer:?}");
        assert_eq!(
            prompts, 1,
            "{context}: one Jinnie Fay prompt for the single compound two-copy creation"
        );
        assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);

        let tokens = has_token_controlled_by(&runner, P0);
        assert_eq!(
            tokens.len(),
            2,
            "{context}: one copy token per attacker must enter, got {tokens:?}"
        );
        match answer {
            Answer::Decline => {
                for (attacker, name, toughness) in [
                    (attacker_a, ATTACKER_NAME, 4),
                    (attacker_b, SECOND_ATTACKER_NAME, 3),
                ] {
                    let copy = tokens
                        .iter()
                        .copied()
                        .find(|token| runner.state().objects[token].name.as_str() == name)
                        .unwrap_or_else(|| {
                            panic!("{context}: missing copy of {name} in {tokens:?}")
                        });
                    let object = &runner.state().objects[&copy];
                    assert!(object.is_token);
                    assert_eq!(object.controller, P0);
                    assert_eq!(object.power(Reader::Outside), Some(0), "{name}: power");
                    assert_eq!(
                        object.toughness(Reader::Outside),
                        Some(toughness),
                        "{name}: toughness"
                    );
                    assert_blocking(&runner, copy, attacker, &context);
                }
            }
            Answer::AcceptCat | Answer::AcceptDog => {
                for token in &tokens {
                    assert_jinnie_substitute(&runner, *token, answer, &context);
                }
                let mut blockers = Vec::new();
                for attacker in [attacker_a, attacker_b] {
                    let assigned = blockers_of(&runner, attacker);
                    assert_eq!(
                        assigned.len(),
                        1,
                        "{context}: each attacker gets exactly one substitute blocker"
                    );
                    let blocker = assigned[0];
                    assert_blocking(&runner, blocker, attacker, &context);
                    blockers.push(blocker);
                }
                blockers.sort();
                blockers.dedup();
                assert_eq!(
                    blockers.len(),
                    2,
                    "{context}: each attacker is blocked by its own distinct token"
                );
            }
        }

        let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
        assert_sorted_sets_equal(
            &exiled,
            &tokens,
            &format!(
                "{context}: both tokens, and only both tokens, must be exiled at end of combat"
            ),
        );
    }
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

/// CR 509.4 + CR 506.3a + CR 614.1a + CR 614.6: two animated Mutavaults attack
/// with Chatterfang in play, so Mirror Match creates one Squirrel per copy
/// batch and each Squirrel blocks its own Mutavault. The land copies enter
/// without blocking (CR 506.3a); Fog prevents combat damage so all four tokens
/// are exiled at end of combat.
#[test]
fn mirror_match_two_animated_mutavaults_get_one_squirrel_each_and_land_copies_stay_unblocking() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vault_a = scenario.add_real_card(P1, "Mutavault", Zone::Battlefield, db);
    let vault_b = scenario.add_real_card(P1, "Mutavault", Zone::Battlefield, db);
    let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let fog = scenario.add_real_card(P0, "Fog", Zone::Hand, db);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    scenario.with_mana_pool(
        P1,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    runner.activate(vault_a, 1).resolve();
    runner.activate(vault_b, 1).resolve();
    runner.advance_until_stack_empty();
    for vault in [vault_a, vault_b] {
        assert!(
            runner.state().objects[&vault]
                .card_types
                .core_types
                .contains(&CoreType::Creature),
            "reach guard: Mutavault's animation makes it a creature"
        );
    }

    reach_caster_priority_in_declare_blockers(
        &mut runner,
        &[
            (vault_a, AttackTarget::Player(P0)),
            (vault_b, AttackTarget::Player(P0)),
        ],
    );
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    assert_mirror_match_finished_without_parked_state(
        &runner,
        mirror,
        "animated Mutavaults with Chatterfang",
    );

    pass_priority_to(&mut runner, P0, "cast Fog after Mirror Match");
    runner
        .act(GameAction::ActivateAbility {
            source_id: forest,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Forest for green mana");
    let _outcome = runner.cast(fog).resolve();
    assert_eq!(
        runner.state().objects[&fog].zone,
        Zone::Graveyard,
        "reach guard: Fog resolves before combat damage"
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        4,
        "two land copies plus two Squirrels, got {tokens:?}"
    );
    let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
    assert_eq!(
        squirrels.len(),
        2,
        "reach guard: Chatterfang adds one Squirrel per copy batch"
    );
    let copies = token_ids_with_name(&runner, P0, "Mutavault");
    assert_eq!(copies.len(), 2, "one Mutavault copy per attacker");
    for copy in &copies {
        let object = &runner.state().objects[copy];
        assert!(object.is_token);
        assert_eq!(object.controller, P0);
        assert!(
            object.card_types.core_types.contains(&CoreType::Land),
            "the copy is still a land"
        );
        assert!(
            !object.card_types.core_types.contains(&CoreType::Creature),
            "CR 506.3a: the copy is not a creature"
        );
        assert_not_blocking(&runner, *copy, "animated land copy");
    }

    let mut blocking_squirrels = Vec::new();
    for vault in [vault_a, vault_b] {
        let assigned = blockers_of(&runner, vault);
        assert_eq!(
            assigned.len(),
            1,
            "CR 509.4: every Mutavault must be blocked by exactly one Squirrel, got {assigned:?}"
        );
        let squirrel = assigned[0];
        assert!(
            squirrels.contains(&squirrel),
            "the blocker is a Squirrel token, got {squirrel:?}"
        );
        assert_eq!(
            blocking_attackers_of(&runner, squirrel),
            vec![vault],
            "the Squirrel blocks its own Mutavault"
        );
        assert_attacker_blocked(&runner, vault, "Mutavault attacker");
        blocking_squirrels.push(squirrel);
    }
    blocking_squirrels.sort();
    blocking_squirrels.dedup();
    assert_eq!(
        blocking_squirrels.len(),
        2,
        "each Mutavault has its own distinct Squirrel"
    );

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        "Fog keeps all four tokens alive until Mirror Match's delayed trigger exiles them",
    );
    // A token that leaves the battlefield ceases to exist, so none of the four
    // may remain on it.
    for token in &tokens {
        assert!(
            runner
                .state()
                .objects
                .get(token)
                .is_none_or(|object| object.zone != Zone::Battlefield),
            "the token {token:?} must be gone from the battlefield at end of combat"
        );
    }
}

/// CR 509.4 + CR 614.1a + CR 614.6: with Chatterfang in play and two ordinary
/// attackers, each copy batch creates its own Squirrel, so each attacker is
/// blocked by its own copy and exactly one Squirrel.
#[test]
fn mirror_match_two_attackers_with_chatterfang_each_attacker_gets_its_own_copy_and_squirrel() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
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
    assert_mirror_match_finished_without_parked_state(
        &runner,
        mirror,
        "two attackers with Chatterfang",
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        4,
        "two copies plus two Squirrels must enter, got {tokens:?}"
    );
    let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
    assert_eq!(
        squirrels.len(),
        2,
        "reach guard: Chatterfang applied to the compound event"
    );
    for (attacker, name, toughness) in [
        (attacker_a, ATTACKER_NAME, 4),
        (attacker_b, SECOND_ATTACKER_NAME, 3),
    ] {
        let copies = token_ids_with_name(&runner, P0, name);
        assert_eq!(copies.len(), 1, "one copy of {name} must enter");
        let copy = copies[0];
        let object = &runner.state().objects[&copy];
        assert!(object.is_token);
        assert_eq!(object.controller, P0);
        assert_eq!(object.power(Reader::Outside), Some(0), "{name}: power");
        assert_eq!(
            object.toughness(Reader::Outside),
            Some(toughness),
            "{name}: toughness"
        );
        let assigned = blockers_of(&runner, attacker);
        assert_eq!(
            assigned.len(),
            2,
            "{name}: its own copy and one Squirrel must block it, got {assigned:?}"
        );
        assert!(
            assigned.contains(&copy),
            "{name}: its own copy blocks it, got {assigned:?}"
        );
        let squirrel_blockers: Vec<ObjectId> = assigned
            .iter()
            .copied()
            .filter(|blocker| squirrels.contains(blocker))
            .collect();
        assert_eq!(
            squirrel_blockers.len(),
            1,
            "{name}: exactly one Squirrel must block it, got {squirrel_blockers:?}"
        );
        assert_eq!(
            blocking_attackers_of(&runner, copy),
            vec![attacker],
            "{name}: the copy blocks only its own attacker"
        );
        assert_eq!(
            blocking_attackers_of(&runner, squirrel_blockers[0]),
            vec![attacker],
            "{name}: the Squirrel blocks only its own attacker"
        );
        assert_attacker_blocked(&runner, attacker, name);
    }
    let mut squirrel_attackers = Vec::new();
    for attacker in [attacker_a, attacker_b] {
        for blocker in blockers_of(&runner, attacker) {
            if squirrels.contains(&blocker) {
                squirrel_attackers.push(blocker);
            }
        }
    }
    squirrel_attackers.sort();
    squirrel_attackers.dedup();
    assert_eq!(
        squirrel_attackers.len(),
        2,
        "each Squirrel blocks a different attacker"
    );

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        "all four blocking tokens must be exiled at end of combat",
    );
}

/// CR 509.4 + CR 614.1a + CR 614.6: Parallel Lives doubles each copy batch, so
/// each attacker gets two copies of itself as blockers and all four copies are
/// exiled at end of combat.
#[test]
fn mirror_match_two_attackers_with_parallel_lives_each_attacker_gets_two_copies() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _parallel_lives = scenario.add_real_card(P0, "Parallel Lives", Zone::Battlefield, db);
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
    assert_mirror_match_finished_without_parked_state(
        &runner,
        mirror,
        "two attackers with Parallel Lives",
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        4,
        "Parallel Lives doubles each attacker's copy, got {tokens:?}"
    );
    assert_eq!(
        token_ids_with_subtype(&runner, P0, "Squirrel").len(),
        0,
        "no token appender is in play"
    );
    for (attacker, name, toughness) in [
        (attacker_a, ATTACKER_NAME, 4),
        (attacker_b, SECOND_ATTACKER_NAME, 3),
    ] {
        let copies = token_ids_with_name(&runner, P0, name);
        assert_eq!(
            copies.len(),
            2,
            "Parallel Lives must double the {name} copy"
        );
        for copy in &copies {
            let object = &runner.state().objects[copy];
            assert!(object.is_token);
            assert_eq!(object.controller, P0);
            assert_eq!(object.power(Reader::Outside), Some(0), "{name}: power");
            assert_eq!(
                object.toughness(Reader::Outside),
                Some(toughness),
                "{name}: toughness"
            );
        }
        let assigned = blockers_of(&runner, attacker);
        assert_eq!(
            assigned.len(),
            2,
            "{name}: two copies must block it, got {assigned:?}"
        );
        for blocker in &assigned {
            assert_eq!(
                runner.state().objects[blocker].name,
                name,
                "{name}: only copies of the attacker block it"
            );
            assert_eq!(
                blocking_attackers_of(&runner, *blocker),
                vec![attacker],
                "{name}: each copy blocks its own attacker"
            );
        }
        assert_attacker_blocked(&runner, attacker, name);
    }

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        "Mirror Match's ruling: both tokens for each attacker are exiled at end of combat",
    );
}

/// CR 616.1e + CR 616.1f + CR 509.4 + CR 614.1a + CR 614.6: with Chatterfang
/// and Jinnie Fay both applicable, P0 orders Chatterfang first and answers
/// Jinnie Fay's single optional prompt. Declined keeps each attacker's own copy
/// and one Squirrel; accepted replaces all four with Cats (2/2 haste) or Dogs
/// (3/1 vigilance), two blockers per attacker. All tokens are exiled at end of
/// combat.
#[test]
fn mirror_match_two_attackers_with_chatterfang_and_jinnie_fay_distribute_each_attackers_blockers() {
    for answer in [Answer::Decline, Answer::AcceptCat, Answer::AcceptDog] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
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
        let prompts = settle_order_and_jinnie(&mut runner, jinnie, CHATTERFANG, answer);
        let context = format!("{answer:?}");
        assert_eq!(
            prompts.order, 1,
            "{context}: one CR 616.1 order prompt for Chatterfang and Jinnie Fay"
        );
        assert_eq!(
            prompts.jinnie, 1,
            "{context}: one Jinnie Fay optional prompt for the event"
        );
        assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);

        let tokens = has_token_controlled_by(&runner, P0);
        assert_eq!(
            tokens.len(),
            4,
            "{context}: four tokens must enter, got {tokens:?}"
        );
        match answer {
            Answer::Decline => {
                let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
                assert_eq!(
                    squirrels.len(),
                    2,
                    "{context}: reach guard: Chatterfang created two Squirrels"
                );
                let mut squirrel_attackers = Vec::new();
                for (attacker, name, toughness) in [
                    (attacker_a, ATTACKER_NAME, 4),
                    (attacker_b, SECOND_ATTACKER_NAME, 3),
                ] {
                    let copies = token_ids_with_name(&runner, P0, name);
                    assert_eq!(copies.len(), 1, "{context}: one copy of {name}");
                    let copy = copies[0];
                    let object = &runner.state().objects[&copy];
                    assert!(object.is_token);
                    assert_eq!(object.controller, P0);
                    assert_eq!(
                        object.power(Reader::Outside),
                        Some(0),
                        "{context}: {name} power"
                    );
                    assert_eq!(
                        object.toughness(Reader::Outside),
                        Some(toughness),
                        "{context}: {name} toughness"
                    );
                    let assigned = blockers_of(&runner, attacker);
                    assert_eq!(
                        assigned.len(),
                        2,
                        "{context}: {name} gets its copy and one Squirrel, got {assigned:?}"
                    );
                    assert!(
                        assigned.contains(&copy),
                        "{context}: its own copy blocks {name}"
                    );
                    let squirrel_blockers: Vec<ObjectId> = assigned
                        .iter()
                        .copied()
                        .filter(|blocker| squirrels.contains(blocker))
                        .collect();
                    assert_eq!(
                        squirrel_blockers.len(),
                        1,
                        "{context}: exactly one Squirrel blocks {name}, got {squirrel_blockers:?}"
                    );
                    assert_eq!(
                        blocking_attackers_of(&runner, copy),
                        vec![attacker],
                        "{context}: the copy blocks only {name}"
                    );
                    assert_eq!(
                        blocking_attackers_of(&runner, squirrel_blockers[0]),
                        vec![attacker],
                        "{context}: the Squirrel blocks only {name}"
                    );
                    assert_attacker_blocked(&runner, attacker, &context);
                    squirrel_attackers.push((squirrel_blockers[0], attacker));
                }
                assert_ne!(
                    squirrel_attackers[0].0, squirrel_attackers[1].0,
                    "{context}: each attacker gets its own Squirrel"
                );
            }
            Answer::AcceptCat | Answer::AcceptDog => {
                assert_eq!(
                    token_ids_with_subtype(&runner, P0, "Squirrel").len(),
                    0,
                    "{context}: Jinnie Fay replaces every token of the event"
                );
                for token in &tokens {
                    assert_jinnie_substitute(&runner, *token, answer, &context);
                }
                let mut blocker_pairs = Vec::new();
                for attacker in [attacker_a, attacker_b] {
                    let assigned = blockers_of(&runner, attacker);
                    assert_eq!(
                        assigned.len(),
                        2,
                        "{context}: each attacker gets two substitute blockers, got {assigned:?}"
                    );
                    for blocker in &assigned {
                        assert_eq!(
                            blocking_attackers_of(&runner, *blocker),
                            vec![attacker],
                            "{context}: each substitute blocks one attacker"
                        );
                        blocker_pairs.push(*blocker);
                    }
                    assert_attacker_blocked(&runner, attacker, &context);
                }
                assert_sorted_sets_equal(
                    &blocker_pairs,
                    &tokens,
                    &format!("{context}: all four substitutes block one of the two attackers"),
                );
            }
        }

        let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
        assert_sorted_sets_equal(
            &exiled,
            &tokens,
            &format!("{context}: all four blocking tokens must be exiled at end of combat"),
        );
    }
}

/// CR 614.1a + CR 616.1f: PIN (green before and after the distribution fix) —
/// Second Harvest copies all four tokens (two Soldiers and two Squirrels), and
/// Chatterfang appends four Squirrels in total, whether split per copy batch or
/// placed on the first one. Totals and ownership are identical.
#[test]
fn second_harvest_chatterfang_totals_and_owners_are_unchanged_pin() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
    let raise = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db);
    let second_harvest = scenario.add_real_card(P0, "Second Harvest", Zone::Hand, db);
    let plains: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_basic_land(P0, ManaColor::White))
        .collect();
    let forests: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    assert_eq!(
        runner.state().objects[&chatterfang].zone,
        Zone::Battlefield,
        "reach guard: Chatterfang is on the battlefield before the first token creation"
    );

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
    assert!(runner.state().stack.is_empty(), "Raise the Alarm finishes");
    let originals = has_token_controlled_by(&runner, P0);
    assert_eq!(
        originals.len(),
        4,
        "reach guard: Raise the Alarm's two Soldiers plus two Chatterfang Squirrels"
    );
    assert_eq!(token_ids_with_subtype(&runner, P0, "Soldier").len(), 2);
    assert_eq!(token_ids_with_subtype(&runner, P0, "Squirrel").len(), 2);
    assert_eq!(
        runner.state().last_created_token_ids.len(),
        4,
        "Raise the Alarm's event published its four tokens"
    );

    for forest in &forests {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *forest,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Forest for green mana");
    }
    let _outcome = runner.cast(second_harvest).resolve();
    assert!(runner.state().stack.is_empty(), "Second Harvest finishes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no replacement prompt remains, got {:?}",
        runner.state().waiting_for
    );

    let created = runner.state().last_created_token_ids.clone();
    assert_eq!(
        created.len(),
        8,
        "PIN: Second Harvest's four copy batches plus four Chatterfang Squirrels"
    );
    for token in &created {
        let object = &runner.state().objects[token];
        assert!(object.is_token, "created {token:?} must be a token");
        assert_eq!(object.controller, P0, "P0 controls {token:?}");
        assert_eq!(object.owner, P0, "P0 owns {token:?}");
        assert_eq!(
            object.zone,
            Zone::Battlefield,
            "{token:?} is on the battlefield"
        );
    }
    for original in &originals {
        assert_eq!(
            runner.state().objects[original].zone,
            Zone::Battlefield,
            "the original token {original:?} remains on the battlefield"
        );
    }
    assert_eq!(
        has_token_controlled_by(&runner, P1).len(),
        0,
        "P1 controls no tokens"
    );
    assert_eq!(
        has_token_controlled_by(&runner, P0).len(),
        12,
        "PIN: four original tokens plus eight created tokens"
    );
    assert_eq!(
        token_ids_with_subtype(&runner, P0, "Soldier").len(),
        4,
        "PIN: two Soldier originals plus two Soldier copies"
    );
    assert_eq!(
        token_ids_with_subtype(&runner, P0, "Squirrel").len(),
        8,
        "PIN: two Squirrel originals, two Squirrel copies, and four new Squirrels"
    );
}

/// CR 509.4 + CR 506.3e + CR 614.1a + CR 616.1f: Queen Allenal of Ruadach
/// appends one Soldier to the single Mirror Match creation event. The two
/// admitted copy batches pin different attackers, so the event-level appender
/// rule leaves the added Soldier's blocking attacker to its controller (CR
/// 509.4): the engine prompts with both live attackers and the chosen one is
/// the sole attacker the Soldier blocks. The original copies keep their own
/// pinned attackers, and all three tokens are exiled at end of combat.
#[test]
fn mirror_match_two_attackers_with_queen_allenal_chooses_which_attacker_the_soldier_blocks() {
    for choose_b in [false, true] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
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

        let context = if choose_b {
            "Queen Allenal: choose the second attacker"
        } else {
            "Queen Allenal: choose the first attacker"
        };
        let (soldier, valid_attackers) = expect_blocking_attacker_choice(&runner, context);
        assert_sorted_sets_equal(
            &valid_attackers,
            &[attacker_a, attacker_b],
            &format!("{context}: both live attackers are offered exactly once"),
        );
        let entrant = &runner.state().objects[&soldier];
        assert!(entrant.is_token, "{context}: the entrant is a token");
        assert_eq!(entrant.controller, P0, "{context}: P0 controls the Soldier");
        assert!(
            entrant
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Soldier"),
            "{context}: the entrant is the appended Soldier, got {:?}",
            entrant.card_types.subtypes
        );

        let chosen = if choose_b { attacker_b } else { attacker_a };
        answer_blocking_attacker_choice(&mut runner, chosen, context);
        settle_mirror_match_after_blocking_answers(&mut runner, context);
        assert_mirror_match_finished_without_parked_state(&runner, mirror, context);

        let tokens = has_token_controlled_by(&runner, P0);
        assert_eq!(
            tokens.len(),
            3,
            "{context}: two copy tokens plus one appended Soldier, got {tokens:?}"
        );
        let soldiers = token_ids_with_subtype(&runner, P0, "Soldier");
        assert_eq!(
            soldiers,
            vec![soldier],
            "{context}: Queen Allenal's Soldier entered once with the prompted id"
        );
        let soldier_object = &runner.state().objects[&soldier];
        assert_eq!(
            soldier_object.controller, P0,
            "{context}: P0 controls the Soldier"
        );
        assert_eq!(
            soldier_object.power(Reader::Outside),
            Some(1),
            "{context}: Soldier power"
        );
        assert_eq!(
            soldier_object.toughness(Reader::Outside),
            Some(1),
            "{context}: Soldier toughness"
        );
        assert!(
            soldier_object.color.contains(&ManaColor::White),
            "{context}: the appended Soldier is white, got {:?}",
            soldier_object.color
        );
        assert!(
            soldier_object
                .card_types
                .core_types
                .contains(&CoreType::Creature),
            "{context}: the appended Soldier is a creature token"
        );

        let ox_copy = token_ids_with_name(&runner, P0, ATTACKER_NAME);
        let walker_copy = token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME);
        assert_eq!(ox_copy.len(), 1, "{context}: one Ox copy, got {ox_copy:?}");
        assert_eq!(
            walker_copy.len(),
            1,
            "{context}: one Walker copy, got {walker_copy:?}"
        );
        let copy_of_a = ox_copy[0];
        let copy_of_b = walker_copy[0];
        assert_eq!(
            blocking_attackers_of(&runner, copy_of_a),
            vec![attacker_a],
            "{context}: the Ox copy keeps its own pinned attacker"
        );
        assert_eq!(
            blocking_attackers_of(&runner, copy_of_b),
            vec![attacker_b],
            "{context}: the Walker copy keeps its own pinned attacker"
        );
        assert_attacker_blocked(&runner, attacker_a, context);
        assert_attacker_blocked(&runner, attacker_b, context);

        assert_eq!(
            blocking_attackers_of(&runner, soldier),
            vec![chosen],
            "{context}: the Soldier blocks the chosen attacker"
        );
        let chosen_blockers = blockers_of(&runner, chosen);
        assert_sorted_sets_equal(
            &chosen_blockers,
            &[if choose_b { copy_of_b } else { copy_of_a }, soldier],
            &format!("{context}: the chosen attacker is blocked by its copy and the Soldier"),
        );
        let other = if choose_b { attacker_a } else { attacker_b };
        let other_copy = if choose_b { copy_of_a } else { copy_of_b };
        assert_eq!(
            blockers_of(&runner, other),
            vec![other_copy],
            "{context}: the other attacker is blocked only by its own copy"
        );

        let ledger = runner.state().last_created_token_ids.clone();
        assert_eq!(
            ledger.len(),
            3,
            "{context}: the compound event published its two copies and the Soldier"
        );
        assert_sorted_sets_equal(
            &ledger,
            &tokens,
            &format!("{context}: the ledger names the copies and the Soldier"),
        );

        let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
        assert_sorted_sets_equal(
            &exiled,
            &tokens,
            &format!(
                "{context}: Mirror Match's delayed trigger exiles both copies and the Soldier"
            ),
        );
    }
}

/// CR 616.1 + CR 614.1a + CR 614.6 + CR 509.4: with Halving Season controlled
/// by P1 and Chatterfang controlled by P0, two attackers with different kinds
/// (Yoked Ox and Phyrexian Walker) make the CR 616.1 order choice decide
/// whether any token survives. Chatterfang first makes two copies and two
/// Squirrels, then Halving Season halves each kind (each copy kind to zero and
/// the two Squirrels to one). Halving Season first halves each copy kind to
/// zero, so Chatterfang has nothing to append. The rules do not decide which
/// attacker the odd surviving Squirrel blocks, so only its total and blocking
/// validity are asserted.
#[test]
fn mirror_match_two_attackers_with_halving_season_and_chatterfang_order() {
    for (first, expected_tokens) in [(CHATTERFANG, 1usize), (HALVING_SEASON, 0usize)] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
        let _halving_season = scenario.add_real_card(P1, HALVING_SEASON, Zone::Battlefield, db);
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

        let order_prompts = settle_chatterfang_and_halving(&mut runner, first);
        let context = format!("order {first} first");
        assert_eq!(
            order_prompts, 1,
            "{context}: one CR 616.1 order prompt for Chatterfang and Halving Season"
        );
        assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);

        let tokens = has_token_controlled_by(&runner, P0);
        assert_eq!(
            tokens.len(),
            expected_tokens,
            "{context}: total tokens must be {expected_tokens}, got {tokens:?}"
        );
        assert_eq!(
            token_ids_with_name(&runner, P0, ATTACKER_NAME).len(),
            0,
            "{context}: no Yoked Ox copy survives Halving Season"
        );
        assert_eq!(
            token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME).len(),
            0,
            "{context}: no Phyrexian Walker copy survives Halving Season"
        );
        let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
        assert_eq!(
            squirrels.len(),
            expected_tokens,
            "{context}: every surviving token is a Squirrel, got {squirrels:?}"
        );
        for squirrel in &squirrels {
            let object = &runner.state().objects[squirrel];
            assert!(object.is_token, "{context}: {squirrel:?} is a token");
            assert_eq!(object.controller, P0, "{context}: P0 controls {squirrel:?}");
            let blocked = blocking_attackers_of(&runner, *squirrel);
            assert_eq!(
                blocked.len(),
                1,
                "{context}: the Squirrel blocks exactly one attacker, got {blocked:?}"
            );
            let attacked = blocked[0];
            assert!(
                attacked == attacker_a || attacked == attacker_b,
                "{context}: the Squirrel must block one of the two copied attackers, got {attacked:?}"
            );
            assert!(
                blockers_of(&runner, attacked).contains(squirrel),
                "{context}: the Squirrel must be in its attacker's blocker list"
            );
            assert_attacker_blocked(&runner, attacked, &context);
        }

        let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
        assert_sorted_sets_equal(
            &exiled,
            &tokens,
            &format!("{context}: every surviving token is exiled at end of combat"),
        );
    }
}

/// CR 616.1 + CR 614.1a + CR 614.6 + CR 509.4: with Jinnie Fay applied before
/// Chatterfang, declining Jinnie Fay keeps both copies and adds a Squirrel to
/// each attacker's batch; accepting Cat or Dog replaces each batch with one
/// substitute, and Chatterfang then appends a Squirrel to each substitute's
/// batch. Every attacker keeps its own blocker(s) and all four tokens are
/// exiled at end of combat.
#[test]
fn mirror_match_two_attackers_with_jinnie_fay_before_chatterfang_keep_each_attackers_blockers() {
    for answer in [Answer::Decline, Answer::AcceptCat, Answer::AcceptDog] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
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

        let prompts = settle_order_and_jinnie(&mut runner, jinnie, JINNIE_FAY, answer);
        let context = format!("Jinnie Fay first, {answer:?}");
        assert_eq!(
            prompts.order, 1,
            "{context}: one CR 616.1 order prompt for Chatterfang and Jinnie Fay"
        );
        assert_eq!(
            prompts.jinnie, 1,
            "{context}: one Jinnie Fay optional prompt for the event"
        );
        assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);

        let tokens = has_token_controlled_by(&runner, P0);
        assert_eq!(
            tokens.len(),
            4,
            "{context}: two original or substitute tokens plus two Squirrels must enter, got {tokens:?}"
        );
        let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
        assert_eq!(
            squirrels.len(),
            2,
            "{context}: Chatterfang must add one Squirrel per batch, got {squirrels:?}"
        );
        let mut covered = Vec::new();
        for (attacker, name, toughness) in [
            (attacker_a, ATTACKER_NAME, 4),
            (attacker_b, SECOND_ATTACKER_NAME, 3),
        ] {
            let assigned = blockers_of(&runner, attacker);
            assert_eq!(
                assigned.len(),
                2,
                "{context}: {name} keeps its own blocker and one Squirrel, got {assigned:?}"
            );
            let own_squirrels: Vec<ObjectId> = assigned
                .iter()
                .copied()
                .filter(|blocker| squirrels.contains(blocker))
                .collect();
            assert_eq!(
                own_squirrels.len(),
                1,
                "{context}: exactly one Squirrel blocks {name}, got {own_squirrels:?}"
            );
            let squirrel = own_squirrels[0];
            assert_eq!(
                blocking_attackers_of(&runner, squirrel),
                vec![attacker],
                "{context}: the Squirrel blocks only its own batch's attacker {name}"
            );
            let other_blocker = assigned
                .iter()
                .copied()
                .find(|blocker| *blocker != squirrel)
                .expect("the attacker has its own copy or substitute blocker");
            assert_eq!(
                blocking_attackers_of(&runner, other_blocker),
                vec![attacker],
                "{context}: {name}'s own blocker blocks only {name}"
            );
            match answer {
                Answer::Decline => {
                    let copies = token_ids_with_name(&runner, P0, name);
                    assert_eq!(
                        copies.len(),
                        1,
                        "{context}: one copy of {name} must enter, got {copies:?}"
                    );
                    assert_eq!(
                        other_blocker, copies[0],
                        "{context}: the {name} copy blocks its own attacker"
                    );
                    let object = &runner.state().objects[&other_blocker];
                    assert!(object.is_token);
                    assert_eq!(object.controller, P0);
                    assert_eq!(object.power(Reader::Outside), Some(0), "{name}: power");
                    assert_eq!(
                        object.toughness(Reader::Outside),
                        Some(toughness),
                        "{name}: toughness"
                    );
                }
                Answer::AcceptCat | Answer::AcceptDog => {
                    assert_jinnie_substitute(&runner, other_blocker, answer, &context);
                }
            }
            assert_attacker_blocked(&runner, attacker, &context);
            covered.push(other_blocker);
            covered.push(squirrel);
        }
        assert_sorted_sets_equal(
            &covered,
            &tokens,
            &format!("{context}: every token blocks exactly one of the two attackers"),
        );

        let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
        assert_sorted_sets_equal(
            &exiled,
            &tokens,
            &format!("{context}: all four tokens must be exiled at end of combat"),
        );
    }
}

/// Pass priority (and order any pending triggers) until Mirror Match has
/// finished and priority is open with both stacks empty. A replacement prompt
/// here is a failure: the caller expected none.
fn settle_without_replacement_prompt(runner: &mut GameRunner, context: &str) {
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty() =>
            {
                return;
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
            other => {
                panic!("{context}: unexpected prompt while Mirror Match finishes: {other:?}")
            }
        }
    }
    panic!("{context}: Mirror Match did not settle to Priority with empty stacks");
}

/// CR 616.1 + CR 616.1e + CR 616.1f + CR 509.4 + CR 614.1a + CR 614.6:
/// Halving Season (P1) and Chatterfang plus Jinnie Fay (P0) all apply to
/// Mirror Match's one creation event while two identical Yoked Oxen attack.
/// Chatterfang splits one Squirrel batch per attacker, so after P0 applies
/// Chatterfang first the remaining order (Halving Season vs Jinnie Fay)
/// decides who blocks whom: with Halving Season next, one Yoked Ox copy and one
/// Squirrel survive (the engine's per-kind remainder carry keeps the second
/// batch of each kind, both B's), and Jinnie Fay's accepted Cats keep both
/// blocking B; with Jinnie Fay's Cats next, all four tokens become one kind and
/// Halving Season then leaves one Cat for A and one Cat for B. P0 must be asked
/// for that second order rather than have it applied silently.
#[test]
fn mirror_match_halving_season_chatterfang_jinnie_fay_order_stays_a_choice() {
    for next in [HALVING_SEASON, JINNIE_FAY] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let attacker_b = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
        let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
        let _halving_season = scenario.add_real_card(P1, HALVING_SEASON, Zone::Battlefield, db);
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
        let context = format!("next {next}");

        let WaitingFor::ReplacementChoice {
            player,
            candidates,
            kind,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!(
                "{context}: expected the initial ordering prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0, "{context}: P0 orders its own token creation");
        assert_eq!(
            kind,
            ReplacementChoiceKind::Order,
            "{context}: all three replacements are ordered"
        );
        let mut offered: Vec<String> = candidates
            .iter()
            .map(|candidate| candidate.source_name.clone())
            .collect();
        offered.sort();
        let mut expected = vec![
            CHATTERFANG.to_string(),
            HALVING_SEASON.to_string(),
            JINNIE_FAY.to_string(),
        ];
        expected.sort();
        assert_eq!(
            offered, expected,
            "{context}: the initial prompt offers all three replacements"
        );
        let chatterfang_index = candidates
            .iter()
            .position(|candidate| candidate.source_name == CHATTERFANG)
            .expect("Chatterfang is offered");
        runner
            .act(GameAction::ChooseReplacement {
                index: chatterfang_index,
            })
            .expect("apply Chatterfang first");

        // With one Squirrel batch per attacker, the remaining two replacements
        // differ only in who blocks whom, so the player must still choose.
        let WaitingFor::ReplacementChoice {
            player,
            candidates,
            kind,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!(
                "{context}: after Chatterfang first, the remaining order must be offered, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0, "{context}: P0 chooses the remaining order");
        assert_eq!(
            kind,
            ReplacementChoiceKind::Order,
            "{context}: remaining candidates are an order choice: {candidates:?}"
        );
        let mut remaining_names: Vec<String> = candidates
            .iter()
            .map(|candidate| candidate.source_name.clone())
            .collect();
        remaining_names.sort();
        let mut expected_remaining = vec![HALVING_SEASON.to_string(), JINNIE_FAY.to_string()];
        expected_remaining.sort();
        assert_eq!(
            remaining_names, expected_remaining,
            "{context}: Halving Season and Jinnie Fay are both offered"
        );
        let next_index = candidates
            .iter()
            .position(|candidate| candidate.source_name == next)
            .expect("the chosen remaining replacement is offered");
        runner
            .act(GameAction::ChooseReplacement { index: next_index })
            .expect("apply the chosen remaining replacement");

        // Jinnie Fay still has her accept/decline branch either way; accept Cat.
        answer_jinnie_prompt(&mut runner, jinnie, Answer::AcceptCat);
        settle_without_replacement_prompt(&mut runner, &context);
        assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);

        let tokens = has_token_controlled_by(&runner, P0);
        let cats = token_ids_with_subtype(&runner, P0, "Cat");
        assert_eq!(
            cats.len(),
            2,
            "{context}: accepting Cats creates two Cat tokens, got {tokens:?}"
        );
        assert_sorted_sets_equal(
            &cats,
            &tokens,
            &format!("{context}: every created token is a Cat"),
        );
        for cat in &cats {
            assert_jinnie_substitute(&runner, *cat, Answer::AcceptCat, &context);
        }

        if next == HALVING_SEASON {
            // Halving Season creates half of each kind (one Yoked Ox copy, one
            // Squirrel). The engine's per-kind remainder carry keeps the second
            // batch of each kind, B's copy and B's Squirrel; both inherit B's
            // blocking rider (CR 509.4 + CR 614.6), and Jinnie Fay's accepted
            // Cats replace them one for one still blocking B. (Declining Jinnie
            // Fay leaves the Ox B copy and Squirrel B, still both blocking B.)
            assert!(
                blockers_of(&runner, attacker_a).is_empty(),
                "{context}: Halving Season leaves no blocker for A"
            );
            let b_blockers = blockers_of(&runner, attacker_b);
            assert_eq!(
                b_blockers.len(),
                2,
                "{context}: B keeps the Ox copy and the Squirrel, turned into two Cats, got {b_blockers:?}"
            );
            assert_sorted_sets_equal(&b_blockers, &cats, &format!("{context}: both Cats block B"));
            for blocker in &b_blockers {
                assert_eq!(
                    blocking_attackers_of(&runner, *blocker),
                    vec![attacker_b],
                    "{context}: each Cat blocks only B"
                );
            }
            assert_attacker_blocked(&runner, attacker_b, &context);
        } else {
            // Jinnie Fay's Cats come first: all four tokens (two Ox copies and
            // two Squirrels) become one Cat kind. Halving Season then halves
            // that one kind from four to two, which leaves one blocker for A
            // and one blocker for B.
            let a_blockers = blockers_of(&runner, attacker_a);
            let b_blockers = blockers_of(&runner, attacker_b);
            assert_eq!(
                a_blockers.len(),
                1,
                "{context}: Halving Season leaves one Cat for A, got {a_blockers:?}"
            );
            assert_eq!(
                b_blockers.len(),
                1,
                "{context}: Halving Season leaves one Cat for B, got {b_blockers:?}"
            );
            assert_ne!(
                a_blockers[0], b_blockers[0],
                "{context}: the two survivors block different attackers"
            );
            assert_eq!(
                blocking_attackers_of(&runner, a_blockers[0]),
                vec![attacker_a],
                "{context}: A's Cat blocks only A"
            );
            assert_eq!(
                blocking_attackers_of(&runner, b_blockers[0]),
                vec![attacker_b],
                "{context}: B's Cat blocks only B"
            );
            assert_attacker_blocked(&runner, attacker_a, &context);
            assert_attacker_blocked(&runner, attacker_b, &context);
        }
    }
}

/// CR 616.1 + CR 616.1e + CR 616.1f + CR 509.4 + CR 614.1a + CR 614.6:
/// Chatterfang and Parallel Lives both modify Mirror Match's creation event
/// for two attackers. The two orders give the same result — Parallel Lives
/// doubles each copy batch and Chatterfang's Squirrels double with it, every
/// batch keeping its own attacker's blocking rider — so no ordering prompt
/// appears. `luck_bobblehead_die_results.rs::token_replacements` records that
/// this pair commutes ("two alone commute: Chatterfang and Parallel Lives");
/// `appended_token_batch_replacement_order.rs::chatterfang_squirrel_with_parallel_lives_first`
/// exercises the same pairing with Halving Season third, choosing Parallel
/// Lives first and expecting no further prompt because Chatterfang and Halving
/// Season then commute. Positive reach guard:
/// `mirror_match_halving_season_chatterfang_jinnie_fay_order_stays_a_choice`
/// above has the same two-attacker Mirror Match shape with orders that differ
/// and does prompt.
#[test]
fn mirror_match_orders_with_equal_outcomes_still_do_not_prompt_for_two_attackers() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
    let _parallel_lives = scenario.add_real_card(P0, "Parallel Lives", Zone::Battlefield, db);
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
    assert_mirror_match_finished_without_parked_state(
        &runner,
        mirror,
        "Chatterfang and Parallel Lives commute for two attackers",
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        8,
        "Parallel Lives doubles each attacker's copy and its Squirrel, got {tokens:?}"
    );
    let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
    assert_eq!(
        squirrels.len(),
        4,
        "two Squirrels per attacker, got {squirrels:?}"
    );
    assert_eq!(
        token_ids_with_name(&runner, P0, ATTACKER_NAME).len(),
        2,
        "Parallel Lives doubles the Yoked Ox copy"
    );
    assert_eq!(
        token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME).len(),
        2,
        "Parallel Lives doubles the Phyrexian Walker copy"
    );

    let mut all_blockers = Vec::new();
    for (attacker, name) in [
        (attacker_a, ATTACKER_NAME),
        (attacker_b, SECOND_ATTACKER_NAME),
    ] {
        let assigned = blockers_of(&runner, attacker);
        assert_eq!(
            assigned.len(),
            4,
            "{name}: its two copies and two Squirrels block it, got {assigned:?}"
        );
        let copy_blockers: Vec<ObjectId> = assigned
            .iter()
            .copied()
            .filter(|blocker| runner.state().objects[blocker].name == name)
            .collect();
        assert_eq!(
            copy_blockers.len(),
            2,
            "{name}: two copies of {name} block it, got {copy_blockers:?}"
        );
        let squirrel_blockers: Vec<ObjectId> = assigned
            .iter()
            .copied()
            .filter(|blocker| squirrels.contains(blocker))
            .collect();
        assert_eq!(
            squirrel_blockers.len(),
            2,
            "{name}: two Squirrels block it, got {squirrel_blockers:?}"
        );
        for blocker in &assigned {
            assert_eq!(
                blocking_attackers_of(&runner, *blocker),
                vec![attacker],
                "{name}: blocker {blocker:?} blocks only its own attacker"
            );
        }
        assert_attacker_blocked(&runner, attacker, name);
        all_blockers.extend(assigned);
    }
    assert_sorted_sets_equal(
        &all_blockers,
        &tokens,
        "every token blocks one of the two attackers",
    );
}

fn only_token_name(runner: &GameRunner, player: PlayerId, name: &str, context: &str) -> ObjectId {
    match token_ids_with_name(runner, player, name).as_slice() {
        [id] => *id,
        other => panic!("{context}: expected exactly one {name} token, got {other:?}"),
    }
}

fn only_token_subtype(
    runner: &GameRunner,
    player: PlayerId,
    subtype: &str,
    context: &str,
) -> ObjectId {
    match token_ids_with_subtype(runner, player, subtype).as_slice() {
        [id] => *id,
        other => panic!("{context}: expected exactly one {subtype} token, got {other:?}"),
    }
}

fn expect_blocking_attacker_choice(
    runner: &GameRunner,
    context: &str,
) -> (ObjectId, Vec<ObjectId>) {
    match runner.state().waiting_for.clone() {
        WaitingFor::EntryBlockingAttackerChoice {
            player,
            object_id,
            valid_attackers,
        } => {
            assert_eq!(
                player, P0,
                "{context}: the entrant's controller P0 chooses the attacker to block"
            );
            (object_id, valid_attackers)
        }
        other => {
            panic!("{context}: expected WaitingFor::EntryBlockingAttackerChoice, got {other:?}")
        }
    }
}

fn answer_blocking_attacker_choice(runner: &mut GameRunner, attacker: ObjectId, context: &str) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(attacker)),
        })
        .expect("answer the blocking attacker choice");
    let _ = context;
}

fn settle_mirror_match_after_blocking_answers(runner: &mut GameRunner, context: &str) {
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty() =>
            {
                return;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Mirror Match settles");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order trigger(s)");
            }
            other => {
                panic!("{context}: unexpected prompt after blocking answers: {other:?}")
            }
        }
    }
    panic!("{context}: Mirror Match did not settle after blocking answers");
}

fn answer_replacement_order_first(runner: &mut GameRunner, first_name: &str, context: &str) {
    match runner.state().waiting_for.clone() {
        WaitingFor::ReplacementChoice {
            player,
            candidates,
            kind,
            ..
        } => {
            assert_eq!(
                kind,
                ReplacementChoiceKind::Order,
                "{context}: expected a CR 616.1 order prompt, got {candidates:?}"
            );
            assert_eq!(player, P0, "{context}: P0 orders its own replacements");
            let index = candidates
                .iter()
                .position(|candidate| candidate.source_name == first_name)
                .unwrap_or_else(|| {
                    panic!("{context}: {first_name} must be an order candidate, got {candidates:?}")
                });
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("apply the chosen replacement first");
        }
        other => panic!("{context}: expected ReplacementChoice order, got {other:?}"),
    }
}

/// CR 509.4 + CR 614.1a + CR 616.1f: with one attacking creature every
/// admitted Mirror Match copy batch pins that same attacker, so the event-level
/// appender rule gives Queen Allenal's Soldier that pin instead of a controller
/// choice: both tokens enter blocking the attacker without any prompt.
#[test]
fn mirror_match_one_attacker_with_queen_allenal_inherits_the_named_pin_without_prompt() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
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
    assert_mirror_match_finished_without_parked_state(
        &runner,
        mirror,
        "one attacker with Queen Allenal",
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        2,
        "one copy plus one appended Soldier, got {tokens:?}"
    );
    let soldier = only_token_subtype(&runner, P0, "Soldier", "one attacker");
    let copy = only_token_name(&runner, P0, ATTACKER_NAME, "one attacker");
    assert_eq!(
        blocking_attackers_of(&runner, copy),
        vec![attacker],
        "the copy blocks its pinned attacker"
    );
    assert_eq!(
        blocking_attackers_of(&runner, soldier),
        vec![attacker],
        "the appended Soldier inherits the unanimous named attacker without a prompt"
    );
    assert_attacker_blocked(&runner, attacker, "one attacker with Queen Allenal");

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        "both the copy and the Soldier are exiled at end of combat",
    );
}

/// CR 506.3a + CR 509.4 + CR 614.1a: Peregrin Took appends a Food artifact
/// token to Mirror Match's two-attacker creation event. The event-level
/// appender rule carries the controller-choice intent, but the actual entrant
/// is not a creature, so it enters with no block and no prompt is ever raised.
#[test]
fn mirror_match_two_attackers_with_peregrin_took_food_enters_unblocking_without_prompt() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _took = scenario.add_real_card(P0, "Peregrin Took", Zone::Battlefield, db);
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
    assert_mirror_match_finished_without_parked_state(
        &runner,
        mirror,
        "two attackers with Peregrin Took",
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        3,
        "two copies plus one appended Food, got {tokens:?}"
    );
    let food = only_token_subtype(&runner, P0, "Food", "Peregrin Took");
    let food_object = &runner.state().objects[&food];
    assert!(food_object.is_token, "the Food is a token");
    assert_eq!(food_object.controller, P0, "P0 controls the Food");
    assert!(
        !food_object
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "the Food is not a creature, got {:?}",
        food_object.card_types.core_types
    );
    assert_not_blocking(&runner, food, "Peregrin Took Food");

    let ox_copy = only_token_name(&runner, P0, ATTACKER_NAME, "Peregrin Took");
    let walker_copy = only_token_name(&runner, P0, SECOND_ATTACKER_NAME, "Peregrin Took");
    assert_eq!(
        blocking_attackers_of(&runner, ox_copy),
        vec![attacker_a],
        "the Ox copy keeps its own pinned attacker"
    );
    assert_eq!(
        blocking_attackers_of(&runner, walker_copy),
        vec![attacker_b],
        "the Walker copy keeps its own pinned attacker"
    );
    assert_eq!(
        blockers_of(&runner, attacker_a),
        vec![ox_copy],
        "only the Ox copy blocks attacker A"
    );
    assert_eq!(
        blockers_of(&runner, attacker_b),
        vec![walker_copy],
        "only the Walker copy blocks attacker B"
    );

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        "Mirror Match exiles both copies and the appended Food",
    );
}

/// CR 509.4 + CR 614.1a + CR 616.1f: with Queen Allenal applied before
/// Parallel Lives, Parallel Lives doubles the appended Soldier batch to two.
/// Each of the two Soldier entrants is a separate per-token controller choice;
/// after the first answer only the first Soldier is published and the second
/// prompt waits, and different answers seat the two Soldiers on different
/// attackers. The four copies keep their own pinned attackers.
#[test]
fn mirror_match_two_attackers_with_queen_allenal_and_parallel_lives_prompts_twice() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
    let _parallel_lives = scenario.add_real_card(P0, "Parallel Lives", Zone::Battlefield, db);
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
    answer_replacement_order_first(&mut runner, QUEEN_ALLENAL, "Allenal before Parallel Lives");

    let context = "Allenal then Parallel Lives";
    let (first_soldier, first_valid) = expect_blocking_attacker_choice(&runner, context);
    assert_sorted_sets_equal(
        &first_valid,
        &[attacker_a, attacker_b],
        &format!("{context}: first prompt offers both attackers"),
    );
    answer_blocking_attacker_choice(&mut runner, attacker_a, context);

    let (second_soldier, second_valid) = expect_blocking_attacker_choice(&runner, context);
    assert_ne!(
        first_soldier, second_soldier,
        "{context}: the second prompt is for the second Soldier entrant"
    );
    assert_sorted_sets_equal(
        &second_valid,
        &[attacker_a, attacker_b],
        &format!("{context}: second prompt offers both attackers"),
    );
    answer_blocking_attacker_choice(&mut runner, attacker_b, context);

    settle_mirror_match_after_blocking_answers(&mut runner, context);
    assert_mirror_match_finished_without_parked_state(&runner, mirror, context);

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        6,
        "{context}: four doubled copies plus two doubled Soldiers, got {tokens:?}"
    );
    let soldiers = token_ids_with_subtype(&runner, P0, "Soldier");
    assert_eq!(
        soldiers.len(),
        2,
        "{context}: Parallel Lives doubled the Soldier batch, got {soldiers:?}"
    );
    assert_sorted_sets_equal(
        &soldiers,
        &[first_soldier, second_soldier],
        &format!("{context}: both prompted Soldier ids entered exactly once"),
    );
    assert_eq!(
        blocking_attackers_of(&runner, first_soldier),
        vec![attacker_a],
        "{context}: the first Soldier blocks attacker A"
    );
    assert_eq!(
        blocking_attackers_of(&runner, second_soldier),
        vec![attacker_b],
        "{context}: the second Soldier blocks attacker B"
    );

    let ox_copies = token_ids_with_name(&runner, P0, ATTACKER_NAME);
    let walker_copies = token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME);
    assert_eq!(
        ox_copies.len(),
        2,
        "{context}: two Ox copies, got {ox_copies:?}"
    );
    assert_eq!(
        walker_copies.len(),
        2,
        "{context}: two Walker copies, got {walker_copies:?}"
    );
    for copy in &ox_copies {
        assert_eq!(
            blocking_attackers_of(&runner, *copy),
            vec![attacker_a],
            "{context}: every Ox copy blocks attacker A"
        );
    }
    for copy in &walker_copies {
        assert_eq!(
            blocking_attackers_of(&runner, *copy),
            vec![attacker_b],
            "{context}: every Walker copy blocks attacker B"
        );
    }
    let mut expected_a = ox_copies.clone();
    expected_a.push(first_soldier);
    assert_sorted_sets_equal(
        &blockers_of(&runner, attacker_a),
        &expected_a,
        &format!("{context}: attacker A is blocked by two Ox copies and the first Soldier"),
    );
    let mut expected_b = walker_copies.clone();
    expected_b.push(second_soldier);
    assert_sorted_sets_equal(
        &blockers_of(&runner, attacker_b),
        &expected_b,
        &format!("{context}: attacker B is blocked by two Walker copies and the second Soldier"),
    );
    assert_attacker_blocked(&runner, attacker_a, context);
    assert_attacker_blocked(&runner, attacker_b, context);

    let ledger = runner.state().last_created_token_ids.clone();
    assert_eq!(
        ledger.len(),
        6,
        "{context}: the compound event published all six tokens"
    );
    assert_sorted_sets_equal(
        &ledger,
        &tokens,
        &format!("{context}: the ledger names all six tokens"),
    );

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        &format!("{context}: all six tokens are exiled at end of combat"),
    );
}

/// CR 509.4 + CR 506.3e + CR 614.1a: Flash Foliage's Saproling is pinned to
/// target attacker B. Queen Allenal's appended Soldier sees that unanimous pin
/// through the event-level appender rule, so neither token prompts and both
/// enter blocking B (attacker A stays unblocked).
#[test]
fn flash_foliage_with_queen_allenal_inherits_named_blocking_attacker_without_prompt() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
    let foliage = scenario.add_real_card(P0, "Flash Foliage", Zone::Hand, db);
    let forests: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let drawn = scenario.add_card_to_library_top(P0, "Drawn Card");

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
    for forest in &forests {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *forest,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Forest for green mana");
    }
    let _outcome = runner.cast(foliage).target_object(attacker_b).resolve();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Flash Foliage + Queen Allenal must finish without a blocking prompt, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "Flash Foliage finished");
    let p0 = runner
        .state()
        .players
        .iter()
        .find(|player| player.id == P0)
        .expect("P0 exists");
    assert!(
        p0.hand.iter().any(|id| *id == drawn),
        "Flash Foliage's draw tail must complete"
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        2,
        "one Saproling plus one appended Soldier, got {tokens:?}"
    );
    let saproling = only_token_subtype(&runner, P0, "Saproling", "Flash Foliage");
    let soldier = only_token_subtype(&runner, P0, "Soldier", "Flash Foliage");
    assert_eq!(
        blocking_attackers_of(&runner, saproling),
        vec![attacker_b],
        "the Saproling blocks the spell's named target"
    );
    assert_eq!(
        blocking_attackers_of(&runner, soldier),
        vec![attacker_b],
        "the appended Soldier inherits the unanimous named pin without a prompt"
    );
    assert!(
        blockers_of(&runner, attacker_a).is_empty(),
        "attacker A is not blocked"
    );
    assert_sorted_sets_equal(
        &blockers_of(&runner, attacker_b),
        &[saproling, soldier],
        "both tokens block attacker B",
    );
    assert_attacker_blocked(&runner, attacker_b, "Flash Foliage");
}

/// CR 509.4 + CR 614.1a + CR 616.1f: an ordinary token creation with no
/// blocking rider and no admitted pinned/blocks event leaves Queen Allenal's
/// appended Soldier unspecified (Pinned, no pin): the three Soldiers enter
/// with no combat membership and no prompt is raised.
#[test]
fn raise_the_alarm_with_queen_allenal_creates_three_soldiers_without_prompt() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
    let raise = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db);
    let plains: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_basic_land(P0, ManaColor::White))
        .collect();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    for plains in &plains {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *plains,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Plains for white mana");
    }
    let _outcome = runner.cast(raise).resolve();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Raise the Alarm + Queen Allenal must finish without a blocking prompt, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "Raise the Alarm finished");
    assert!(
        runner.state().combat.is_none(),
        "no combat exists, so the added Soldier must be unspecified"
    );
    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        3,
        "two Soldiers plus Queen Allenal's appended Soldier"
    );
    assert_eq!(
        token_ids_with_subtype(&runner, P0, "Soldier").len(),
        3,
        "all three tokens are Soldiers"
    );
    let ledger = runner.state().last_created_token_ids.clone();
    assert_eq!(
        ledger.len(),
        3,
        "the compound event published all three tokens"
    );
    assert_sorted_sets_equal(
        &ledger,
        &tokens,
        "the ledger names the two originals and the appended Soldier",
    );
}

/// CR 509.4 + serde compatibility: an old `TokenSpec` JSON without the new
/// `blocking_choice` field loads as `Pinned` with its named pin intact; the new
/// choice-only state serializes only when unresolved and the setters keep
/// `ControllerChooses` and pins disjoint.
#[test]
fn old_token_spec_json_without_blocking_choice_loads_as_pinned() {
    let old_json = r#"{
        "characteristics": {
            "display_name": "Soldier",
            "power": 1,
            "toughness": 1,
            "core_types": ["Creature"],
            "subtypes": ["Soldier"],
            "supertypes": [],
            "colors": ["White"],
            "keywords": []
        },
        "script_name": "Soldier",
        "static_abilities": [],
        "enter_with_counters": [],
        "tapped": false,
        "enters_attacking": false,
        "sacrifice_at": null,
        "source_id": 0,
        "controller": 0,
        "blocking_attacker": 7
    }"#;
    let spec: TokenSpec =
        serde_json::from_str(old_json).expect("old TokenSpec JSON (no blocking_choice) must load");
    assert_eq!(spec.blocking_attacker, Some(ObjectId(7)));
    assert_eq!(spec.blocking_attacker_incarnation, None);
    assert_eq!(spec.blocking_choice, TokenBlockingChoice::Pinned);
    assert_eq!(
        spec.blocking_attacker_ref(),
        Some(ObjectIncarnationRef::of(ObjectId(7), LEGACY_INCARNATION)),
        "an old ID-only pin keeps its legacy-incarnation semantics"
    );
    let reserialized = serde_json::to_value(&spec).expect("reserialize old spec");
    assert!(
        reserialized.get("blocking_choice").is_none(),
        "Pinned is omitted from the wire: {reserialized}"
    );

    let mut choice = spec.clone();
    choice.set_blocking_choice(TokenBlockingChoice::ControllerChooses);
    assert_eq!(
        choice.blocking_choice,
        TokenBlockingChoice::ControllerChooses
    );
    assert!(choice.blocking_attacker.is_none());
    assert!(choice.blocking_attacker_incarnation.is_none());
    let choice_json = serde_json::to_value(&choice).expect("serialize choice spec");
    assert_eq!(
        choice_json.get("blocking_choice"),
        Some(&serde_json::json!("ControllerChooses")),
        "only unresolved choice writes the field: {choice_json}"
    );
    assert!(choice_json.get("blocking_attacker").is_none());
    assert!(choice_json.get("blocking_attacker_incarnation").is_none());

    choice.set_blocking_attacker_ref(Some(ObjectIncarnationRef::of(ObjectId(9), 3)));
    assert_eq!(choice.blocking_choice, TokenBlockingChoice::Pinned);
    assert_eq!(choice.blocking_attacker, Some(ObjectId(9)));
    assert_eq!(choice.blocking_attacker_incarnation, Some(3));

    let mut reversed = spec;
    reversed.set_blocking_choice(TokenBlockingChoice::ControllerChooses);
    reversed.set_blocking_attacker_ref(None);
    assert_eq!(
        reversed.blocking_choice,
        TokenBlockingChoice::ControllerChooses,
        "clearing a pin does not manufacture a pinned choice"
    );
}

/// CR 509.4 + CR 506.3e + CR 800.4a: if the offered attacker leaves combat
/// while the prompt is up, a stale choice refreshes the live set through the
/// shared entry authority: one survivor is seated without a prompt and zero
/// survivors leave the Soldier entering unblocking.
#[test]
fn blocking_offered_attackers_refresh_when_attackers_leave_combat() {
    for remove_a_too in [false, true] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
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
        let context = if remove_a_too {
            "both attackers leave combat at the prompt"
        } else {
            "one attacker leaves combat at the prompt"
        };
        let (soldier, offered) = expect_blocking_attacker_choice(&runner, context);
        assert_sorted_sets_equal(
            &offered,
            &[attacker_a, attacker_b],
            &format!("{context}: both attackers were offered before departure"),
        );
        assert!(
            remove_object_from_combat(runner.state_mut(), attacker_b),
            "{context}: attacker B must be in combat to leave"
        );
        if remove_a_too {
            assert!(
                remove_object_from_combat(runner.state_mut(), attacker_a),
                "{context}: attacker A must be in combat to leave"
            );
        }
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(attacker_b)),
            })
            .expect("a stale offered attacker refreshes the live set");
        settle_mirror_match_after_blocking_answers(&mut runner, context);
        assert_mirror_match_finished_without_parked_state(&runner, mirror, context);
        let soldier_object = &runner.state().objects[&soldier];
        assert!(soldier_object.is_token);
        if remove_a_too {
            assert_not_blocking(&runner, soldier, context);
            assert!(
                blockers_of(&runner, attacker_a).is_empty(),
                "{context}: no blocker may remain on departed attacker A"
            );
            assert!(
                blockers_of(&runner, attacker_b).is_empty(),
                "{context}: no blocker may remain on departed attacker B"
            );
        } else {
            assert_eq!(
                blocking_attackers_of(&runner, soldier),
                vec![attacker_a],
                "{context}: the sole surviving attacker is auto-seated"
            );
            assert_attacker_blocked(&runner, attacker_a, context);
        }
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::EntryBlockingAttackerChoice { .. }
            ),
            "{context}: the stale offer must not remain open"
        );
    }
}

/// CR 509.4 + CR 614.12a + CR 800.4a + CR 800.4b: serializing the game state
/// while the Soldier's blocking prompt is open and restoring it keeps the
/// parked entry and its continuation answerable.
#[test]
fn blocking_attacker_prompt_round_trips_through_serialized_state() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
    let _parallel_lives = scenario.add_real_card(P0, "Parallel Lives", Zone::Battlefield, db);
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
    answer_replacement_order_first(&mut runner, QUEEN_ALLENAL, "Allenal before Parallel Lives");
    let context = "serialized blocking prompt";
    let (first_soldier, _) = expect_blocking_attacker_choice(&runner, context);
    let saved = serde_json::to_string(runner.state()).expect("the parked state serializes");
    let restored: engine::types::game_state::GameState =
        serde_json::from_str(&saved).expect("the parked state deserializes");
    // fails if the restored EntryBlockingAttackerChoice answer stops calling place_blocking (crates/engine/src/game/engine_resolution_choices.rs:3815): each restored Soldier would have no block of its own.
    let mut runner = GameRunner::from_state(restored);
    let (restored_soldier, restored_offered) = expect_blocking_attacker_choice(&runner, context);
    assert_eq!(
        restored_soldier, first_soldier,
        "the restored prompt is still for the first Soldier, got {restored_soldier:?}"
    );
    assert_sorted_sets_equal(
        &restored_offered,
        &[attacker_a, attacker_b],
        "the restored prompt still offers both attackers",
    );
    assert!(
        blocking_attackers_of(&runner, first_soldier).is_empty(),
        "reach guard: the restored Soldier has no block of its own before its answer"
    );
    answer_blocking_attacker_choice(&mut runner, attacker_a, context);
    let (second_soldier, second_offered) = expect_blocking_attacker_choice(&runner, context);
    assert_ne!(first_soldier, second_soldier);
    assert_sorted_sets_equal(
        &second_offered,
        &[attacker_a, attacker_b],
        "the second prompt still offers both attackers",
    );
    answer_blocking_attacker_choice(&mut runner, attacker_b, context);
    settle_mirror_match_after_blocking_answers(&mut runner, context);
    assert_mirror_match_finished_without_parked_state(&runner, mirror, context);
    let first = &runner.state().objects[&first_soldier];
    let second = &runner.state().objects[&second_soldier];
    assert!(first.is_token && second.is_token);
    assert_eq!(
        blocking_attackers_of(&runner, first_soldier),
        vec![attacker_a],
        "the restored first Soldier itself blocks the attacker answered for it"
    );
    assert_eq!(
        blocking_attackers_of(&runner, second_soldier),
        vec![attacker_b],
        "the restored second Soldier itself blocks the attacker answered for it"
    );
    assert_attacker_blocked(&runner, attacker_a, context);
    assert_attacker_blocked(&runner, attacker_b, context);
}

/// CR 800.4a + CR 800.4b + CR 104.3a: P0 conceding while its Soldier's
/// blocking prompt is open retires the parked continuation and the provisional
/// entrant instead of resuming entry work against a missing object for the
/// remaining living seats.
#[test]
fn conceding_the_choosing_player_retires_the_parked_blocking_entry() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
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
    let context = "chooser concedes at the Soldier prompt";
    let (soldier, _) = expect_blocking_attacker_choice(&runner, context);
    assert!(
        runner.state().objects.contains_key(&soldier),
        "{context}: positive reach guard, the provisional entrant exists before the concession"
    );
    let queue = runner.state().active_counter_additions().expect(
        "reach guard: a plain Soldier's remaining work waits in the counter-additions queue",
    );
    assert!(
        queue.remaining.is_empty(),
        "{context}: the Soldier has no queued counters, got {:?}",
        queue.remaining
    );
    assert!(
        queue
            .completion
            .as_ref()
            .is_some_and(|completion| completion.post_actions.iter().any(|action| matches!(
                action,
                PendingCounterPostAction::FinalizeTokenEntry { object_id, .. } if *object_id == soldier
            ))),
        "{context}: the Soldier's finalizer is queued in the counter post-actions"
    );
    assert!(
        runner.state().pending_token_battlefield_entry.is_none(),
        "{context}: reach guard: a plain Soldier never fills pending_token_battlefield_entry"
    );
    // fails if settle_entry_blocking_choice_after_departure (engine_resolution_choices.rs) stops settling the departed chooser's prompt: the Soldier's counter post-actions stay queued.
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes at the blocking prompt");
    assert!(
        !engine::game::players::is_alive(runner.state(), P0),
        "{context}: P0 has left the game"
    );
    assert!(
        !runner.state().objects.contains_key(&soldier),
        "{context}: the vanished provisional entrant is retired"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::EntryBlockingAttackerChoice { .. }
        ),
        "{context}: no blocking prompt may remain for the departed chooser, got {:?}",
        runner.state().waiting_for
    );
    let state = runner.state();
    assert!(
        state.active_counter_additions().is_none()
            && state
                .resolution_stack
                .iter()
                .all(|frame| !matches!(frame, ResolutionFrame::CounterAdditions(_))),
        "{context}: the Soldier's counter post-action queue must be retired, got waiting {:?}",
        state.waiting_for
    );
    assert!(
        state.active_copy_token().is_none()
            && state
                .resolution_stack
                .iter()
                .all(|frame| !matches!(frame, ResolutionFrame::CopyToken(_))),
        "{context}: no copy-token owner stays parked after the concession"
    );
    assert!(
        state.active_ability_continuation().is_none(),
        "{context}: no ability continuation stays parked after the concession"
    );
    assert!(
        state.pending_replacement.is_none(),
        "{context}: no replacement may remain parked after the concession"
    );
    assert!(
        state.pending_token_battlefield_entry.is_none(),
        "{context}: no parked token entry survives the vanished entrant"
    );
    assert!(
        state.last_created_token_ids.is_empty(),
        "{context}: no created-token ledger entry may survive the concession, got {:?}",
        state.last_created_token_ids
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "{context}: the surviving active player P1 holds priority, got {:?}",
        state.waiting_for
    );
    assert!(
        engine::game::players::is_alive(state, P1),
        "{context}: the priority seat is a living player"
    );
    assert_eq!(
        state.priority_player, P1,
        "{context}: priority_player agrees with the living priority seat"
    );
    assert!(
        has_token_controlled_by(&runner, P0).is_empty(),
        "{context}: P0's tokens leave with P0"
    );
}

/// CR 509.4 + CR 614.1a: Queen Allenal's added Soldier still has its own
/// controller choice after Jinnie Fay's accepted Cat substitute; the Cat that
/// replaced the added batch prompts once, while the Cats replacing the two
/// pinned copies keep their original attackers.
#[test]
fn mirror_match_two_attackers_with_allenal_and_jinnie_fay_cat_prompts_once() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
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
    let context = "Allenal + Jinnie Fay Cat";
    let mut jinnie_answered = false;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::Order,
                candidates,
                ..
            } => {
                let index = candidates
                    .iter()
                    .position(|candidate| candidate.source_name == QUEEN_ALLENAL)
                    .expect("Queen Allenal must be an offered order candidate");
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("apply Queen Allenal first");
            }
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::OptionalBranch,
                ..
            } => {
                assert!(!jinnie_answered, "{context}: Jinnie Fay offers one branch");
                answer_jinnie_prompt(&mut runner, jinnie, Answer::AcceptCat);
                jinnie_answered = true;
            }
            WaitingFor::EntryBlockingAttackerChoice { .. } => break,
            other => panic!("{context}: unexpected prompt before the blocking choice: {other:?}"),
        }
    }
    assert!(
        jinnie_answered,
        "{context}: Jinnie Fay's Cat branch must be offered"
    );
    let (chosen_cat, offered) = expect_blocking_attacker_choice(&runner, context);
    assert_sorted_sets_equal(
        &offered,
        &[attacker_a, attacker_b],
        &format!("{context}: the added Cat's blocking prompt offers both attackers"),
    );
    answer_blocking_attacker_choice(&mut runner, attacker_b, context);
    settle_mirror_match_after_blocking_answers(&mut runner, context);
    assert_mirror_match_finished_without_parked_state(&runner, mirror, context);
    let cats = token_ids_with_subtype(&runner, P0, "Cat");
    assert_eq!(
        cats.len(),
        3,
        "{context}: every token is one Cat, got {cats:?}"
    );
    assert_eq!(
        blockers_of(&runner, attacker_a).len(),
        1,
        "{context}: the pinned Cat for attacker A blocks it"
    );
    assert_eq!(
        blockers_of(&runner, attacker_b).len(),
        2,
        "{context}: the pinned Cat plus the chosen Cat block attacker B"
    );
    assert!(
        blockers_of(&runner, attacker_b).contains(&chosen_cat),
        "{context}: the prompted Cat blocks its chosen attacker"
    );
    for cat in &cats {
        assert_eq!(
            blocking_attackers_of(&runner, *cat).len(),
            1,
            "{context}: each Cat blocks exactly one attacker"
        );
    }
    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(&exiled, &cats, "Allenal + Jinnie Fay Cats are exiled");
}

/// CR 509.4 + CR 509.4a + CR 614.1a: Flash Foliage's Saproling and Queen
/// Allenal's appended Soldier share the named target B. Removing B from combat
/// while the replacement prompt is open leaves both named pins stale, so both
/// tokens enter unblocking with no blocking prompt.
#[test]
fn flash_foliage_named_attacker_removed_before_entry_leaves_both_tokens_unblocking() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
    let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
    let foliage = scenario.add_real_card(P0, "Flash Foliage", Zone::Hand, db);
    let forests: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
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
    for forest in &forests {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *forest,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Forest for green mana");
    }
    let _outcome = runner.cast(foliage).target_object(attacker_b).resolve();
    let context = "Flash Foliage named attacker removed";
    let mut jinnie_optional = false;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::Order,
                candidates,
                ..
            } => {
                let index = candidates
                    .iter()
                    .position(|candidate| candidate.source_name == QUEEN_ALLENAL)
                    .expect("Queen Allenal must be an offered order candidate");
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("apply Queen Allenal first");
            }
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::OptionalBranch,
                ..
            } => {
                assert!(!jinnie_optional);
                assert!(
                    remove_object_from_combat(runner.state_mut(), attacker_b),
                    "{context}: targeted attacker B must be in combat before removal"
                );
                answer_jinnie_prompt(&mut runner, jinnie, Answer::Decline);
                jinnie_optional = true;
                break;
            }
            other => panic!("{context}: expected Jinnie Fay's replacement prompt, got {other:?}"),
        }
    }
    assert!(
        jinnie_optional,
        "{context}: Jinnie Fay's prompt must be reached"
    );
    // Flash Foliage is still on the stack when the tokens enter; stop as soon as
    // both exist and nothing is pending, before the turn can run on (P0 has no library).
    for _ in 0..16 {
        if has_token_controlled_by(&runner, P0).len() >= 2
            && !matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            )
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("{context}: unexpected prompt while tokens enter: {other:?}"),
        }
    }
    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        2,
        "{context}: Saproling and Soldier enter, got {tokens:?}"
    );
    let _saproling = only_token_subtype(&runner, P0, "Saproling", context);
    let _soldier = only_token_subtype(&runner, P0, "Soldier", context);
    for token in &tokens {
        assert_not_blocking(&runner, *token, context);
    }
    assert!(blockers_of(&runner, attacker_a).is_empty());
    assert!(blockers_of(&runner, attacker_b).is_empty());
}

enum ReplacementDriveOutcome {
    Settled,
    BlockingPrompt {
        object_id: ObjectId,
        valid_attackers: Vec<ObjectId>,
    },
}

/// Drive the CR 616.1 order prompts one pick at a time (each pick names the
/// exact offered candidate set first), then stop either at the first
/// `WaitingFor::EntryBlockingAttackerChoice` or once Mirror Match has settled
/// to an empty stack and priority. Returns how many order prompts were answered.
fn drive_replacement_order_prompts(
    runner: &mut GameRunner,
    order_picks: &[(&[&str], &str)],
    context: &str,
) -> (usize, ReplacementDriveOutcome) {
    let mut picked = 0usize;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player,
                candidates,
                kind,
                ..
            } => match kind {
                ReplacementChoiceKind::Order => {
                    assert_eq!(player, P0, "{context}: P0 orders its own replacements");
                    assert!(
                        picked < order_picks.len(),
                        "{context}: unexpected CR 616.1 order prompt #{picked}: {candidates:?}"
                    );
                    let (expected_names, chosen_name) = order_picks[picked];
                    let mut offered: Vec<String> = candidates
                        .iter()
                        .map(|candidate| candidate.source_name.clone())
                        .collect();
                    offered.sort();
                    let mut expected: Vec<String> = expected_names
                        .iter()
                        .map(|name| (*name).to_string())
                        .collect();
                    expected.sort();
                    assert_eq!(
                        offered, expected,
                        "{context}: order prompt #{picked} must offer {expected_names:?}"
                    );
                    let index = candidates
                        .iter()
                        .position(|candidate| candidate.source_name == chosen_name)
                        .unwrap_or_else(|| {
                            panic!(
                                "{context}: {chosen_name} must be an offered order candidate, got {candidates:?}"
                            )
                        });
                    runner
                        .act(GameAction::ChooseReplacement { index })
                        .expect("apply the chosen replacement first");
                    picked += 1;
                }
                other => panic!(
                    "{context}: unexpected replacement choice kind {other:?}: {candidates:?}"
                ),
            },
            WaitingFor::EntryBlockingAttackerChoice {
                player,
                object_id,
                valid_attackers,
            } => {
                assert_eq!(
                    player, P0,
                    "{context}: the entrant's controller P0 chooses the attacker to block"
                );
                return (
                    picked,
                    ReplacementDriveOutcome::BlockingPrompt {
                        object_id,
                        valid_attackers,
                    },
                );
            }
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty() =>
            {
                return (picked, ReplacementDriveOutcome::Settled);
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Mirror Match settles");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order trigger(s)");
            }
            other => panic!("{context}: unexpected prompt after {picked} order pick(s): {other:?}"),
        }
    }
    panic!("{context}: replacement drive did not reach a blocking prompt or settled priority");
}

/// Drive the Allenal/Moonlit Meditation CR 616.1 order choice and Moonlit's
/// optional accept prompt, then return the first
/// `WaitingFor::EntryBlockingAttackerChoice` (entrant id and offered attackers).
fn drive_allenal_moonlit_order_and_blocking(
    runner: &mut GameRunner,
    order_first: &str,
    meditation: ObjectId,
    context: &str,
) -> (ObjectId, Vec<ObjectId>) {
    let mut order_prompts = 0usize;
    let mut moonlit_prompts = 0usize;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player,
                candidates,
                kind,
                ..
            } => match kind {
                ReplacementChoiceKind::Order => {
                    assert_eq!(player, P0, "{context}: P0 orders its own replacements");
                    let mut offered: Vec<String> = candidates
                        .iter()
                        .map(|candidate| candidate.source_name.clone())
                        .collect();
                    offered.sort();
                    let mut expected =
                        vec![QUEEN_ALLENAL.to_string(), MOONLIT_MEDITATION.to_string()];
                    expected.sort();
                    assert_eq!(
                        offered, expected,
                        "{context}: Queen Allenal and Moonlit Meditation are the order candidates"
                    );
                    let index = candidates
                        .iter()
                        .position(|candidate| candidate.source_name == order_first)
                        .unwrap_or_else(|| {
                            panic!("{context}: {order_first} must be an offered order candidate")
                        });
                    runner
                        .act(GameAction::ChooseReplacement { index })
                        .expect("apply the chosen replacement first");
                    order_prompts += 1;
                }
                ReplacementChoiceKind::OptionalBranch => {
                    assert_eq!(player, P0, "{context}: P0 answers Moonlit Meditation");
                    assert_eq!(
                        candidates.len(),
                        2,
                        "{context}: Moonlit Meditation offers accept and decline, got {candidates:?}"
                    );
                    let accept = candidates
                        .iter()
                        .position(|candidate| candidate.source_id == meditation)
                        .unwrap_or_else(|| {
                            panic!(
                                "{context}: Moonlit Meditation's accept candidate is missing: {candidates:?}"
                            )
                        });
                    assert!(
                        candidates
                            .iter()
                            .any(|candidate| candidate.description == "Decline"),
                        "{context}: Moonlit Meditation must offer a Decline branch: {candidates:?}"
                    );
                    runner
                        .act(GameAction::ChooseReplacement { index: accept })
                        .expect("accept Moonlit Meditation's copy substitution");
                    moonlit_prompts += 1;
                }
                other => panic!(
                    "{context}: unexpected replacement choice kind {other:?}: {candidates:?}"
                ),
            },
            WaitingFor::EntryBlockingAttackerChoice {
                player,
                object_id,
                valid_attackers,
            } => {
                assert_eq!(
                    player, P0,
                    "{context}: P0 chooses which attacker its token blocks"
                );
                assert_eq!(
                    order_prompts, 1,
                    "{context}: one CR 616.1 order prompt precedes the blocking choice"
                );
                assert_eq!(
                    moonlit_prompts, 1,
                    "{context}: one Moonlit Meditation optional prompt precedes the blocking choice"
                );
                return (object_id, valid_attackers);
            }
            other => {
                panic!("{context}: unexpected prompt while driving Moonlit Meditation: {other:?}")
            }
        }
    }
    panic!("{context}: no blocking prompt appeared");
}

/// CR 509.4 + CR 614.1a + CR 614.6 + CR 616.1f:
/// - Fixture `m.jsonl:470` Moonlit Meditation: "Enchant artifact or creature
///   you control\nThe first time you would create one or more tokens each turn,
///   you may instead create that many tokens that are copies of enchanted
///   permanent."
/// - Fixture `q.jsonl:14` Queen Allenal of Ruadach: "If one or more creature
///   tokens would be created under your control, those tokens plus a 1/1
///   white Soldier creature token are created instead." Its ruling: anything
///   else specified in the creating effect applies to both the original tokens
///   and the Soldier.
/// - Fixture `y.jsonl:28` Yoked Ox: vanilla 0/4 creature, and `p.jsonl:177`
///   Phyrexian Walker: vanilla 0/3 artifact creature.
///
/// With Queen Allenal + Moonlit Meditation (enchanting an Ox P0 controls)
/// and P0 casting Mirror Match against a Yoked Ox and a Phyrexian Walker:
/// - Order A (Allenal first, then accept Meditation): Allenal appends the
///   ControllerChooses Soldier batch, then Moonlit substitutes all three
///   batches with copies of the enchanted Ox. The Soldier batch's
///   ControllerChooses intent travels onto its substitute, so P0 is STILL
///   asked which attacker the substituted token blocks, with both live
///   attackers offered; the two copy batches keep their pinned attackers.
/// - Order B (Moonlit first, then Allenal): Moonlit replaces the two copy
///   batches with copies of the enchanted Ox (keeping their pins), then
///   Allenal appends one ControllerChooses Soldier, which prompts with both
///   attackers offered.
///
/// Either answer seats the prompted token on the chosen attacker; the two
/// pinned blockers keep their own attackers and all three tokens are exiled at
/// end of combat. Positive reach guard: both the Order prompt and Moonlit's
/// OptionalBranch prompt must be observed before the blocking prompt.
#[test]
fn mirror_match_allenal_and_moonlit_meditation_both_orders_still_prompt_for_the_substituted_token()
{
    for order_first in [QUEEN_ALLENAL, MOONLIT_MEDITATION] {
        let allenal_first = order_first == QUEEN_ALLENAL;
        for choose_b in [false, true] {
            let db = shared_card_db().expect("integration card fixture must load");
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
            let attacker_b =
                scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
            let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
            let host = scenario.add_real_card(P0, ATTACKER_NAME, Zone::Battlefield, db);
            // An Aura cannot enter through add_real_card (it pauses on its attachment
            // choice), so it is built from the fixture card's verbatim Oracle text.
            let meditation = scenario
                .add_enchantment_from_oracle(P0, MOONLIT_MEDITATION, MOONLIT_MEDITATION_ORACLE)
                .id();
            let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
            let islands: Vec<ObjectId> = (0..6)
                .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
                .collect();

            let mut runner = scenario.build();
            runner.attach_as_bestowed_aura(meditation, host);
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

            let context = format!(
                "Moonlit {order_first} first, choose attacker {}",
                if choose_b { "B" } else { "A" }
            );
            let (blocker, offered) = drive_allenal_moonlit_order_and_blocking(
                &mut runner,
                order_first,
                meditation,
                &context,
            );
            assert_sorted_sets_equal(
                &offered,
                &[attacker_a, attacker_b],
                &format!("{context}: both live attackers are offered"),
            );
            let entrant = &runner.state().objects[&blocker];
            assert!(
                entrant.is_token,
                "{context}: the prompted entrant is a token"
            );
            assert_eq!(
                entrant.controller, P0,
                "{context}: P0 controls the prompted entrant"
            );

            let chosen = if choose_b { attacker_b } else { attacker_a };
            answer_blocking_attacker_choice(&mut runner, chosen, &context);
            settle_mirror_match_after_blocking_answers(&mut runner, &context);
            assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);

            let tokens = has_token_controlled_by(&runner, P0);
            assert_eq!(
                tokens.len(),
                3,
                "{context}: two pinned copies plus the substituted token, got {tokens:?}"
            );
            let other_tokens: Vec<ObjectId> = tokens
                .iter()
                .copied()
                .filter(|token| *token != blocker)
                .collect();
            assert_eq!(
                other_tokens.len(),
                2,
                "{context}: exactly two unprompted tokens remain"
            );
            let pinned_a = other_tokens
                .iter()
                .copied()
                .find(|token| blocking_attackers_of(&runner, *token) == vec![attacker_a])
                .unwrap_or_else(|| {
                    panic!("{context}: one pinned copy must block attacker A, got {other_tokens:?}")
                });
            let pinned_b = other_tokens
                .iter()
                .copied()
                .find(|token| blocking_attackers_of(&runner, *token) == vec![attacker_b])
                .unwrap_or_else(|| {
                    panic!("{context}: one pinned copy must block attacker B, got {other_tokens:?}")
                });
            assert_ne!(pinned_a, pinned_b);
            assert_eq!(
                blocking_attackers_of(&runner, blocker),
                vec![chosen],
                "{context}: the prompted token blocks the chosen attacker"
            );
            if allenal_first {
                // Order A: Allenal's Soldier was substituted by Moonlit into a
                // copy of the enchanted Ox, so all three tokens are Ox copies.
                assert_eq!(
                    token_ids_with_name(&runner, P0, ATTACKER_NAME).len(),
                    3,
                    "{context}: Moonlit replaced every batch with copies of the enchanted Ox"
                );
                assert!(
                    token_ids_with_subtype(&runner, P0, "Soldier").is_empty(),
                    "{context}: the Soldier was replaced by the host copy"
                );
                for token in &tokens {
                    assert_eq!(
                        runner.state().objects[token].name,
                        ATTACKER_NAME,
                        "{context}: every entrant is a copy of the enchanted Ox"
                    );
                }
            } else {
                // Order B: Moonlit replaced the two copy batches, then Allenal
                // appended the Soldier whose blocking choice is still open.
                assert_eq!(
                    token_ids_with_name(&runner, P0, ATTACKER_NAME).len(),
                    2,
                    "{context}: Moonlit replaced the two Mirror Match copies with host copies"
                );
                assert_eq!(
                    token_ids_with_subtype(&runner, P0, "Soldier"),
                    vec![blocker],
                    "{context}: the prompted entrant is Queen Allenal's Soldier"
                );
            }
            let (chosen_pinned, other_attacker, other_pinned) = if choose_b {
                (pinned_b, attacker_a, pinned_a)
            } else {
                (pinned_a, attacker_b, pinned_b)
            };
            assert_sorted_sets_equal(
                &blockers_of(&runner, chosen),
                &[chosen_pinned, blocker],
                &format!(
                    "{context}: the chosen attacker is blocked by its copy and the prompted token"
                ),
            );
            assert_sorted_sets_equal(
                &blockers_of(&runner, other_attacker),
                &[other_pinned],
                &format!("{context}: the other attacker is blocked only by its copy"),
            );
            assert_attacker_blocked(&runner, attacker_a, &context);
            assert_attacker_blocked(&runner, attacker_b, &context);

            let ledger = runner.state().last_created_token_ids.clone();
            assert_eq!(
                ledger.len(),
                3,
                "{context}: the compound event published all three tokens"
            );
            assert_sorted_sets_equal(
                &ledger,
                &tokens,
                &format!("{context}: the ledger names the three tokens"),
            );

            let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
            assert_sorted_sets_equal(
                &exiled,
                &tokens,
                &format!("{context}: Mirror Match exiles all three tokens at end of combat"),
            );
        }
    }
}

/// CR 616.1 + CR 616.1f + CR 614.1a + CR 614.6 + CR 509.4:
/// - Fixture `q.jsonl:14` Queen Allenal appends one Soldier per creation event;
/// - Fixture `c.jsonl:259` Chatterfang, Squirrel General appends "that many"
///   Squirrels, one per admitted batch (proportional appender, keeping each
///   originating batch's blocking request);
/// - Fixture `h.jsonl:31` Halving Season halves each opponent's token kind,
///   rounded down (odd remainder carried to the later same-kind batch).
///
/// P1 attacks P0 with two Yoked Oxen and P0 casts Mirror Match with Queen
/// Allenal + Chatterfang on the battlefield. Every first choice leads to a
/// material second CR 616.1 order prompt (all six orders are exercised):
/// - Allenal, Chatterfang, Halving: the two Ox copies halve to one (attacker
///   B's copy), the Soldier halves to zero, and the three Squirrels halve to
///   one Squirrel — the batch appended for the Soldier origin, which inherited
///   ControllerChooses and therefore prompts with both attackers offered. The
///   prompted Squirrel (not the halved-away Soldier) blocks the chosen attacker
///   and the surviving Ox copy blocks attacker B.
/// - Allenal, Halving, Chatterfang: one Ox copy (B) and one Squirrel (B)
///   survive, both pinned to attacker B; no blocking prompt.
/// - Chatterfang, Allenal, Halving: one Ox copy (B) and one Squirrel (B)
///   survive, both pinned to attacker B; no blocking prompt.
/// - Chatterfang, Halving, Allenal: one Ox copy (B), the Soldier (pinned to B,
///   unanimous pin) and one Squirrel (B) survive; no blocking prompt.
/// - Halving, Allenal, Chatterfang: one Ox copy (B), the Soldier (B) and two
///   Squirrels (B) survive; no blocking prompt.
/// - Halving, Chatterfang, Allenal: one Ox copy (B), the Soldier (B) and one
///   Squirrel (B) survive; no blocking prompt.
///
/// Every surviving token is exiled at end of combat.
#[test]
fn mirror_match_allenal_chatterfang_halving_season_survivors_and_prompt_order() {
    struct Row {
        first: &'static str,
        second: &'static str,
        second_candidates: [&'static str; 2],
        expected_ox: usize,
        expected_soldier: usize,
        expected_squirrel: usize,
        prompts_blocking: bool,
    }
    let rows = [
        Row {
            first: QUEEN_ALLENAL,
            second: CHATTERFANG,
            second_candidates: [CHATTERFANG, HALVING_SEASON],
            expected_ox: 1,
            expected_soldier: 0,
            expected_squirrel: 1,
            prompts_blocking: true,
        },
        Row {
            first: QUEEN_ALLENAL,
            second: HALVING_SEASON,
            second_candidates: [CHATTERFANG, HALVING_SEASON],
            expected_ox: 1,
            expected_soldier: 0,
            expected_squirrel: 1,
            prompts_blocking: false,
        },
        Row {
            first: CHATTERFANG,
            second: QUEEN_ALLENAL,
            second_candidates: [QUEEN_ALLENAL, HALVING_SEASON],
            expected_ox: 1,
            expected_soldier: 0,
            expected_squirrel: 1,
            prompts_blocking: false,
        },
        Row {
            first: CHATTERFANG,
            second: HALVING_SEASON,
            second_candidates: [QUEEN_ALLENAL, HALVING_SEASON],
            expected_ox: 1,
            expected_soldier: 1,
            expected_squirrel: 1,
            prompts_blocking: false,
        },
        Row {
            first: HALVING_SEASON,
            second: QUEEN_ALLENAL,
            second_candidates: [QUEEN_ALLENAL, CHATTERFANG],
            expected_ox: 1,
            expected_soldier: 1,
            expected_squirrel: 2,
            prompts_blocking: false,
        },
        Row {
            first: HALVING_SEASON,
            second: CHATTERFANG,
            second_candidates: [QUEEN_ALLENAL, CHATTERFANG],
            expected_ox: 1,
            expected_soldier: 1,
            expected_squirrel: 1,
            prompts_blocking: false,
        },
    ];

    for row in rows.iter() {
        let choices: Vec<bool> = if row.prompts_blocking {
            vec![false, true]
        } else {
            vec![false]
        };
        for choose_b in choices {
            let db = shared_card_db().expect("integration card fixture must load");
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
            let attacker_b = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
            let _halving_season = scenario.add_real_card(P1, HALVING_SEASON, Zone::Battlefield, db);
            let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
            let _chatterfang = scenario.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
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

            let all_candidates: [&str; 3] = [QUEEN_ALLENAL, CHATTERFANG, HALVING_SEASON];
            let picks: [(&[&str], &str); 2] = [
                (&all_candidates[..], row.first),
                (&row.second_candidates[..], row.second),
            ];
            let context = format!("order {} then {}", row.first, row.second);
            let (picked, outcome) = drive_replacement_order_prompts(&mut runner, &picks, &context);
            assert_eq!(
                picked,
                picks.len(),
                "{context}: two CR 616.1 order prompts must be answered"
            );
            match outcome {
                ReplacementDriveOutcome::BlockingPrompt {
                    object_id,
                    valid_attackers,
                } => {
                    assert!(
                        row.prompts_blocking,
                        "{context}: this order must not leave a ControllerChooses token surviving"
                    );
                    let run_context = format!(
                        "{context}, choose attacker {}",
                        if choose_b { "B" } else { "A" }
                    );
                    assert_sorted_sets_equal(
                        &valid_attackers,
                        &[attacker_a, attacker_b],
                        &format!("{run_context}: both live attackers are offered"),
                    );
                    let entrant = &runner.state().objects[&object_id];
                    assert!(
                        entrant.is_token,
                        "{run_context}: the prompted entrant is a token"
                    );
                    assert_eq!(
                        entrant.controller, P0,
                        "{run_context}: P0 controls the prompted entrant"
                    );
                    assert_eq!(
                        entrant.name, "Squirrel Token",
                        "{run_context}: the prompted survivor is the Squirrel that inherited ControllerChooses from the halved-away Soldier batch"
                    );
                    let chosen = if choose_b { attacker_b } else { attacker_a };
                    answer_blocking_attacker_choice(&mut runner, chosen, &run_context);
                    settle_mirror_match_after_blocking_answers(&mut runner, &run_context);
                    assert_mirror_match_finished_without_parked_state(
                        &runner,
                        mirror,
                        &run_context,
                    );

                    let tokens = has_token_controlled_by(&runner, P0);
                    assert_eq!(
                        tokens.len(),
                        2,
                        "{run_context}: the surviving Ox copy and the surviving Squirrel, got {tokens:?}"
                    );
                    let ox = only_token_name(&runner, P0, ATTACKER_NAME, &run_context);
                    let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
                    assert_eq!(
                        squirrels,
                        vec![object_id],
                        "{run_context}: the prompted Squirrel is the only surviving Squirrel"
                    );
                    assert!(
                        token_ids_with_subtype(&runner, P0, "Soldier").is_empty(),
                        "{run_context}: the Soldier was halved to zero"
                    );
                    assert_eq!(
                        blocking_attackers_of(&runner, ox),
                        vec![attacker_b],
                        "{run_context}: the surviving Ox copy keeps its own pin to attacker B"
                    );
                    assert_eq!(
                        blocking_attackers_of(&runner, object_id),
                        vec![chosen],
                        "{run_context}: the Squirrel blocks the chosen attacker"
                    );
                    if choose_b {
                        assert_sorted_sets_equal(
                            &blockers_of(&runner, attacker_b),
                            &[ox, object_id],
                            &format!("{run_context}: attacker B is blocked by the Ox copy and the Squirrel"),
                        );
                        assert!(
                            blockers_of(&runner, attacker_a).is_empty(),
                            "{run_context}: attacker A has no blocker"
                        );
                    } else {
                        assert_sorted_sets_equal(
                            &blockers_of(&runner, attacker_a),
                            &[object_id],
                            &format!("{run_context}: attacker A is blocked only by the Squirrel"),
                        );
                        assert_sorted_sets_equal(
                            &blockers_of(&runner, attacker_b),
                            &[ox],
                            &format!("{run_context}: attacker B is blocked only by the Ox copy"),
                        );
                        assert_attacker_blocked(&runner, attacker_a, &run_context);
                    }
                    assert_attacker_blocked(&runner, attacker_b, &run_context);

                    let ledger = runner.state().last_created_token_ids.clone();
                    assert_eq!(
                        ledger.len(),
                        2,
                        "{run_context}: Mirror Match published both surviving tokens"
                    );
                    assert_sorted_sets_equal(
                        &ledger,
                        &tokens,
                        &format!("{run_context}: the ledger names the surviving tokens"),
                    );
                    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
                    assert_sorted_sets_equal(
                        &exiled,
                        &tokens,
                        &format!(
                            "{run_context}: both surviving tokens are exiled at end of combat"
                        ),
                    );
                }
                ReplacementDriveOutcome::Settled => {
                    assert!(
                        !row.prompts_blocking,
                        "{context}: this order must leave a ControllerChooses token prompting"
                    );
                    assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);
                    let tokens = has_token_controlled_by(&runner, P0);
                    let oxen = token_ids_with_name(&runner, P0, ATTACKER_NAME);
                    let soldiers = token_ids_with_subtype(&runner, P0, "Soldier");
                    let squirrels = token_ids_with_subtype(&runner, P0, "Squirrel");
                    let expected_total =
                        row.expected_ox + row.expected_soldier + row.expected_squirrel;
                    assert_eq!(
                        tokens.len(),
                        expected_total,
                        "{context}: expected {expected_total} surviving tokens, got {tokens:?}"
                    );
                    assert_eq!(
                        oxen.len(),
                        row.expected_ox,
                        "{context}: expected {} Yoked Ox copy, got {oxen:?}",
                        row.expected_ox
                    );
                    assert_eq!(
                        soldiers.len(),
                        row.expected_soldier,
                        "{context}: expected {} Soldier, got {soldiers:?}",
                        row.expected_soldier
                    );
                    assert_eq!(
                        squirrels.len(),
                        row.expected_squirrel,
                        "{context}: expected {} Squirrel(s), got {squirrels:?}",
                        row.expected_squirrel
                    );
                    assert!(
                        blockers_of(&runner, attacker_a).is_empty(),
                        "{context}: attacker A has no blocker"
                    );
                    assert_sorted_sets_equal(
                        &blockers_of(&runner, attacker_b),
                        &tokens,
                        &format!("{context}: every surviving token is pinned to attacker B"),
                    );
                    for token in &tokens {
                        assert_eq!(
                            blocking_attackers_of(&runner, *token),
                            vec![attacker_b],
                            "{context}: surviving token {token:?} is pinned to attacker B"
                        );
                    }
                    assert_attacker_blocked(&runner, attacker_b, &context);

                    let ledger = runner.state().last_created_token_ids.clone();
                    assert_eq!(
                        ledger.len(),
                        expected_total,
                        "{context}: Mirror Match published all {expected_total} surviving tokens"
                    );
                    assert_sorted_sets_equal(
                        &ledger,
                        &tokens,
                        &format!("{context}: the ledger names the surviving tokens"),
                    );
                    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
                    assert_sorted_sets_equal(
                        &exiled,
                        &tokens,
                        &format!("{context}: every surviving token is exiled at end of combat"),
                    );
                }
            }
        }
    }
}

/// CR 616.1 + CR 614.1a + CR 616.1f + CR 509.4:
/// - Fixture `p.jsonl:177` Phyrexian Walker: vanilla 0/3 artifact creature
///   (`core_types: ["Artifact", "Creature"]`, `oracle_text: null`), so two
///   attacking copies are both creature tokens (Queen Allenal applies) and
///   artifact tokens (Stridehangar Automaton applies). Both attackers are
///   included in the Mirror Match creation event with different pinned
///   attackers.
/// - Fixture `q.jsonl:14` Queen Allenal appends one 1/1 white Soldier.
/// - Fixture `s.jsonl:963` Stridehangar Automaton: "If one or more artifact
///   tokens would be created under your control, those tokens plus an
///   additional 1/1 colorless Thopter artifact creature token with flying are
///   created instead." Its ruling applies the creating effect's end-of-combat
///   exile to the additional Thopter.
///
/// Both appended batches inherit `ControllerChooses` because the admitted copy
/// batches pin different attackers (CR 614.6 appender rule), so each prompts
/// with both Walkers offered. With only these two replacements their final
/// behaviour multisets are equal (each order yields two copies plus one Soldier
/// plus one Thopter with identical blocking choices), so the engine auto-applies
/// the candidate order unless it raises a CR 616.1 order prompt; when it does,
/// this test answers it deterministically and checks the applied order matched
/// the pick. The append rule places each newly appended batch immediately after
/// the event's own batch (the first attacker's copy), ahead of earlier appended
/// batches: the replacement applied second has its batch appended first and
/// prompts first (Allenal then Stridehangar gives Thopter then Soldier;
/// Stridehangar then Allenal gives Soldier then Thopter). The application order
/// is read from the engine's `ReplacementApplied` events, so the exact prompt
/// order is asserted whether or not an order prompt appeared. Each answer seats
/// its own token; the copies keep their own pins and all four tokens are exiled
/// at end of combat. Positive reach guard: both replacements applied, both
/// appended batches prompt, both offers contain both attackers, distinct
/// entrant ids with distinct answers.
// fails if the compound token event (effects/token.rs, PendingTokenEventDelivery::remaining) stops delivering its plain batches in event order, which reverses the prompt order.
#[test]
fn mirror_match_two_walkers_with_queen_allenal_and_stridehangar_appended_batches_prompt_in_event_order(
) {
    for requested_first in [QUEEN_ALLENAL, STRIDEHANGAR] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker_a = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
        let stridehangar = scenario.add_real_card(P0, STRIDEHANGAR, Zone::Battlefield, db);
        let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
        let islands: Vec<ObjectId> = (0..6)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
            .collect();

        let mut runner = scenario.build();
        for walker in [attacker_a, attacker_b] {
            let object = &runner.state().objects[&walker];
            assert!(
                object.card_types.core_types.contains(&CoreType::Artifact),
                "fixture check: Phyrexian Walker is an artifact"
            );
            assert!(
                object.card_types.core_types.contains(&CoreType::Creature),
                "fixture check: Phyrexian Walker is a creature"
            );
        }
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
        for island in &islands {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: *island,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("activate Island for blue mana");
        }
        let mirror_card_id = runner.state().objects[&mirror].card_id;
        let mut drive_events = runner
            .act(GameAction::CastSpell {
                object_id: mirror,
                card_id: mirror_card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast Mirror Match during the declare blockers step")
            .events;

        let context = format!(
            "Allenal + Stridehangar vs two Phyrexian Walkers (requested first {requested_first})"
        );
        let mut order_prompted = false;
        let mut prompted: Vec<ObjectId> = Vec::new();
        let mut answers: Vec<(ObjectId, ObjectId)> = Vec::new();
        for _ in 0..64 {
            match runner.state().waiting_for.clone() {
                WaitingFor::ReplacementChoice {
                    player,
                    candidates,
                    kind,
                    ..
                } => match kind {
                    ReplacementChoiceKind::Order => {
                        assert_eq!(player, P0, "{context}: P0 orders its own replacements");
                        assert!(
                            !order_prompted,
                            "{context}: at most one CR 616.1 order prompt for two replacements"
                        );
                        let mut offered: Vec<String> = candidates
                            .iter()
                            .map(|candidate| candidate.source_name.clone())
                            .collect();
                        offered.sort();
                        let mut expected =
                            vec![QUEEN_ALLENAL.to_string(), STRIDEHANGAR.to_string()];
                        expected.sort();
                        assert_eq!(
                            offered, expected,
                            "{context}: order candidates must be Queen Allenal and Stridehangar Automaton"
                        );
                        let index = candidates
                            .iter()
                            .position(|candidate| candidate.source_name == requested_first)
                            .unwrap_or_else(|| {
                                panic!(
                                    "{context}: {requested_first} must be an offered order candidate"
                                )
                            });
                        drive_events.extend(
                            runner
                                .act(GameAction::ChooseReplacement { index })
                                .expect("apply the chosen replacement first")
                                .events,
                        );
                        order_prompted = true;
                    }
                    other => panic!(
                        "{context}: unexpected replacement choice kind {other:?}: {candidates:?}"
                    ),
                },
                WaitingFor::EntryBlockingAttackerChoice {
                    player,
                    object_id,
                    valid_attackers,
                } => {
                    assert_eq!(
                        player, P0,
                        "{context}: P0 chooses which Walker the appended token blocks"
                    );
                    let prompt_index = prompted.len();
                    assert!(
                        prompt_index < 2,
                        "{context}: exactly two appended batches must prompt, got a third for {object_id:?}"
                    );
                    assert_sorted_sets_equal(
                        &valid_attackers,
                        &[attacker_a, attacker_b],
                        &format!("{context}: prompt #{prompt_index} offers both Walkers"),
                    );
                    let name = runner.state().objects[&object_id].name.clone();
                    assert!(
                        name == "Thopter Token" || name == "Soldier Token",
                        "{context}: prompt #{prompt_index} must be for the appended Thopter or Soldier, got {name}"
                    );
                    let entrant = &runner.state().objects[&object_id];
                    assert!(
                        entrant.is_token,
                        "{context}: prompt #{prompt_index} entrant is a token"
                    );
                    assert_eq!(
                        entrant.controller, P0,
                        "{context}: P0 controls prompt #{prompt_index} entrant"
                    );
                    let answer = if prompt_index == 0 {
                        attacker_a
                    } else {
                        attacker_b
                    };
                    drive_events.extend(
                        runner
                            .act(GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(answer)),
                            })
                            .expect("answer the blocking attacker choice")
                            .events,
                    );
                    prompted.push(object_id);
                    answers.push((object_id, answer));
                }
                WaitingFor::Priority { .. }
                    if runner.state().stack.is_empty()
                        && runner.state().resolution_stack.is_empty() =>
                {
                    break;
                }
                WaitingFor::Priority { .. } => {
                    drive_events.extend(
                        runner
                            .act(GameAction::PassPriority)
                            .expect("pass priority while Mirror Match settles")
                            .events,
                    );
                }
                WaitingFor::OrderTriggers { triggers, .. } => {
                    drive_events.extend(
                        runner
                            .act(GameAction::OrderTriggers {
                                order: (0..triggers.len()).collect(),
                            })
                            .expect("order trigger(s)")
                            .events,
                    );
                }
                other => {
                    panic!("{context}: unexpected prompt while driving appended batches: {other:?}")
                }
            }
        }
        assert_eq!(
            prompted.len(),
            2,
            "{context}: both appended batches must prompt once, got {prompted:?}"
        );
        assert_eq!(
            answers.len(),
            2,
            "{context}: both blocking prompts must be answered"
        );
        assert_mirror_match_finished_without_parked_state(&runner, mirror, &context);

        // Application order comes from the engine's own ReplacementApplied
        // events; both mandatory appenders must have applied once to the event.
        let mut applied_order: Vec<ObjectId> = Vec::new();
        for event in &drive_events {
            if let GameEvent::ReplacementApplied { source_id, .. } = event {
                if (*source_id == queen_allenal || *source_id == stridehangar)
                    && !applied_order.contains(source_id)
                {
                    applied_order.push(*source_id);
                }
            }
        }
        assert_eq!(
            applied_order.len(),
            2,
            "{context}: reach guard: Queen Allenal and Stridehangar both applied, got {applied_order:?}"
        );
        let token_name = |source: ObjectId| -> &'static str {
            if source == queen_allenal {
                "Soldier Token"
            } else {
                "Thopter Token"
            }
        };
        if order_prompted {
            let picked = if requested_first == QUEEN_ALLENAL {
                queen_allenal
            } else {
                stridehangar
            };
            assert_eq!(
                applied_order[0], picked,
                "{context}: the answered CR 616.1 order must be the replacement applied first"
            );
        }
        // The second-applied replacement's batch is appended immediately after
        // the event's own batch, ahead of the first-applied batch, so it prompts
        // first.
        let expected_prompt_names = [
            token_name(applied_order[1]).to_string(),
            token_name(applied_order[0]).to_string(),
        ];
        let prompted_names: Vec<String> = prompted
            .iter()
            .map(|token| runner.state().objects[token].name.clone())
            .collect();
        assert_eq!(
            prompted_names, expected_prompt_names,
            "{context}: the two appended batches must prompt in event order (second-applied batch first)"
        );

        let tokens = has_token_controlled_by(&runner, P0);
        assert_eq!(
            tokens.len(),
            4,
            "{context}: two copies, one Soldier and one Thopter, got {tokens:?}"
        );
        let copies = token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME);
        assert_eq!(
            copies.len(),
            2,
            "{context}: two Phyrexian Walker copies, got {copies:?}"
        );
        for copy in &copies {
            let object = &runner.state().objects[copy];
            assert!(
                object.card_types.core_types.contains(&CoreType::Artifact)
                    && object.card_types.core_types.contains(&CoreType::Creature),
                "{context}: copy {copy:?} is an artifact creature"
            );
        }
        let copy_a = copies
            .iter()
            .copied()
            .find(|copy| blocking_attackers_of(&runner, *copy) == vec![attacker_a])
            .unwrap_or_else(|| {
                panic!("{context}: one Walker copy must keep its pin to attacker A, got {copies:?}")
            });
        let copy_b = copies
            .iter()
            .copied()
            .find(|copy| blocking_attackers_of(&runner, *copy) == vec![attacker_b])
            .unwrap_or_else(|| {
                panic!("{context}: one Walker copy must keep its pin to attacker B, got {copies:?}")
            });
        assert_ne!(copy_a, copy_b);

        let thopter = only_token_subtype(&runner, P0, "Thopter", &context);
        let soldier = only_token_subtype(&runner, P0, "Soldier", &context);
        assert!(
            runner.state().objects[&thopter]
                .keywords
                .contains(&Keyword::Flying),
            "{context}: Stridehangar's Thopter has flying"
        );
        assert!(
            runner.state().objects[&thopter]
                .card_types
                .core_types
                .contains(&CoreType::Artifact)
                && runner.state().objects[&thopter]
                    .card_types
                    .core_types
                    .contains(&CoreType::Creature),
            "{context}: Stridehangar's Thopter is an artifact creature"
        );
        assert!(
            runner.state().objects[&soldier]
                .card_types
                .core_types
                .contains(&CoreType::Creature),
            "{context}: Queen Allenal's Soldier is a creature"
        );

        assert_eq!(prompted.len(), answers.len());
        for (index, (token, attacker)) in answers.iter().enumerate() {
            assert_eq!(
                prompted[index], *token,
                "{context}: prompt #{index} token id is recorded in prompt order"
            );
            assert_eq!(
                blocking_attackers_of(&runner, *token),
                vec![*attacker],
                "{context}: prompt #{index} answer seats its own token on the answered attacker"
            );
        }
        assert_sorted_sets_equal(
            &blockers_of(&runner, attacker_a),
            &[copy_a, prompted[0]],
            &format!(
                "{context}: attacker A is blocked by its pinned copy and the first prompted token"
            ),
        );
        assert_sorted_sets_equal(
            &blockers_of(&runner, attacker_b),
            &[copy_b, prompted[1]],
            &format!(
                "{context}: attacker B is blocked by its pinned copy and the second prompted token"
            ),
        );
        assert_attacker_blocked(&runner, attacker_a, &context);
        assert_attacker_blocked(&runner, attacker_b, &context);

        // CR 616.1f + D4 append order: both appended batches stay immediately
        // after the event's own batch (position 0, one attacker's copy), before
        // the second attacker's copy (the last batch), and the ledger is in
        // event order, so the prompted ids must sit in the ledger in prompt order.
        let ledger = runner.state().last_created_token_ids.clone();
        assert_eq!(
            ledger.len(),
            4,
            "{context}: Mirror Match published all four tokens"
        );
        assert!(
            (ledger[0] == copy_a || ledger[0] == copy_b)
                && (ledger[3] == copy_a || ledger[3] == copy_b),
            "{context}: the two copy batches are the event's first and last batches, got {ledger:?}"
        );
        assert_ne!(
            ledger[0], ledger[3],
            "{context}: both copy batches appear in the event order"
        );
        assert_eq!(
            ledger[1], prompted[0],
            "{context}: the first appended batch in event order prompts first"
        );
        assert_eq!(
            ledger[2], prompted[1],
            "{context}: the second appended batch in event order prompts second"
        );
        assert_sorted_sets_equal(
            &ledger,
            &tokens,
            &format!("{context}: the ledger names all four tokens"),
        );

        let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
        assert_sorted_sets_equal(
            &exiled,
            &tokens,
            &format!("{context}: Mirror Match exiles all four tokens at end of combat"),
        );
    }
}

// fails if valid_entry_blocking_attackers or place_blocking (combat.rs) stop routing through entry_blocking_attacker_is_live's active_attack_target pin check: the blinked-Jace attacker is offered again and its copy blocks it.
/// CR 400.7 + CR 506.3e + CR 506.4c + CR 509.4: P1 attacks P0 with a Yoked Ox
/// and a Phyrexian Walker and attacks P0's Jace Beleren with another Phyrexian
/// Walker. P0 controls Queen Allenal of Ruadach and Displacer Kitten and casts
/// Mirror Match; the Kitten trigger resolves first and blinks Jace (new
/// incarnation, CR 400.7), so the Walker aimed at the old Jace is no longer
/// attacking anything (CR 506.4c) even though it stays listed in combat.
/// Queen Allenal's Soldier may be offered only the two attackers aimed at P0;
/// the stale Jace attacker is excluded. Mirror Match's Oracle text copies only
/// creatures attacking you or a planeswalker you control, so the stale attacker
/// should get no copy; the engine still creates one (a pre-existing filter gap:
/// it reads the recorded defending player), and this test pins only that such a
/// copy enters unblocking (CR 506.3e), while the other copies keep their own pins.
#[test]
fn mirror_match_blinked_planeswalker_attacker_is_not_offered_and_its_copy_does_not_block() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ox = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let walker_p0 = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let walker_jace = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let jace = scenario.add_real_card(P0, "Jace Beleren", Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
    let _kitten = scenario.add_real_card(P0, "Displacer Kitten", Zone::Battlefield, db);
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
            (ox, AttackTarget::Player(P0)),
            (walker_p0, AttackTarget::Player(P0)),
            (walker_jace, AttackTarget::Planeswalker(jace)),
        ],
    );
    let jace_incarnation = runner.state().objects[&jace].incarnation;
    let context = "Mirror Match after Displacer Kitten blinks Jace";
    let prompt = cast_mirror_match_and_blink_jace(&mut runner, mirror, &islands, jace);
    assert_eq!(
        runner.state().objects[&jace].zone,
        Zone::Battlefield,
        "{context}: Displacer Kitten returned Jace to the battlefield"
    );
    assert_eq!(
        runner.state().objects[&jace].controller,
        P0,
        "{context}: P0 still controls the returned Jace"
    );
    assert_ne!(
        runner.state().objects[&jace].incarnation,
        jace_incarnation,
        "{context}: CR 400.7: Jace returned as a new object"
    );
    {
        let combat = runner
            .state()
            .combat
            .as_ref()
            .expect("combat must still be active");
        assert!(
            combat
                .attackers
                .iter()
                .any(|info| info.object_id == walker_jace),
            "{context}: reach guard: the Jace attacker is still listed in combat"
        );
        assert!(
            !combat.attacked_permanents.contains_key(&walker_jace),
            "{context}: reach guard: the attacked relation to the old Jace incarnation ended"
        );
    }
    let (soldier, offered) =
        prompt.expect("Queen Allenal's added Soldier must ask which attacker to block");
    assert_eq!(
        runner.state().objects[&soldier].controller,
        P0,
        "{context}: P0 controls the appended Soldier"
    );
    assert!(
        runner.state().objects[&soldier]
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Soldier"),
        "{context}: the prompted entrant is Queen Allenal's Soldier, got {:?}",
        runner.state().objects[&soldier].card_types.subtypes
    );
    assert_sorted_sets_equal(
        &offered,
        &[ox, walker_p0],
        &format!(
            "{context}: only the two attackers aimed at P0 are offered; the blinked-Jace attacker is not"
        ),
    );
    answer_blocking_attacker_choice(&mut runner, ox, context);
    settle_mirror_match_after_blocking_answers(&mut runner, context);
    assert_mirror_match_finished_without_parked_state(&runner, mirror, context);

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        4,
        "{context}: three copy tokens (including the stale Jace attacker's) plus Queen Allenal's Soldier, got {tokens:?}"
    );
    let ox_copy = only_token_name(&runner, P0, ATTACKER_NAME, context);
    assert_eq!(
        blocking_attackers_of(&runner, ox_copy),
        vec![ox],
        "{context}: the Ox copy blocks its own attacker"
    );
    assert_eq!(
        blocking_attackers_of(&runner, soldier),
        vec![ox],
        "{context}: the Soldier blocks the answered attacker"
    );
    let walkers = token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME);
    assert_eq!(
        walkers.len(),
        2,
        "{context}: reach guard: one Walker copy per Walker, including the stale Jace attacker's, got {walkers:?}"
    );
    let walker_p0_copy = walkers
        .iter()
        .copied()
        .find(|copy| blocking_attackers_of(&runner, *copy) == vec![walker_p0])
        .unwrap_or_else(|| {
            panic!("{context}: one Walker copy must block the Walker aimed at P0, got {walkers:?}")
        });
    let walker_jace_copy = walkers
        .iter()
        .copied()
        .find(|copy| *copy != walker_p0_copy)
        .expect("the second Walker copy is the stale Jace attacker's");
    assert_not_blocking(
        &runner,
        walker_jace_copy,
        &format!("{context}: the copy pinned to the attacker whose Jace blinked enters unblocking"),
    );
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must still be active");
    let jace_attacker = combat
        .attackers
        .iter()
        .find(|info| info.object_id == walker_jace)
        .expect("the Jace attacker is still listed in combat");
    assert!(
        !jace_attacker.blocked,
        "{context}: the stale Jace attacker must not be marked blocked by a copy"
    );
    assert!(
        blockers_of(&runner, walker_jace).is_empty(),
        "{context}: no copy blocks the stale Jace attacker, got {:?}",
        blockers_of(&runner, walker_jace)
    );
    assert_sorted_sets_equal(
        &blockers_of(&runner, walker_p0),
        &[walker_p0_copy],
        &format!("{context}: the P0 Walker is blocked by its own copy"),
    );
    assert_sorted_sets_equal(
        &blockers_of(&runner, ox),
        &[ox_copy, soldier],
        &format!("{context}: the Ox is blocked by its copy and the Soldier"),
    );
    assert_attacker_blocked(&runner, ox, context);
    assert_attacker_blocked(&runner, walker_p0, context);

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        &format!("{context}: all four blocking tokens are exiled at end of combat"),
    );
}

// fails if valid_entry_blocking_attackers (combat.rs) stops reading the pinned incarnation through entry_blocking_attacker_is_live: two attackers stay legal and the Soldier prompts instead of forcing the sole live attacker.
/// CR 400.7 + CR 506.3e + CR 506.4c + CR 509.4: with only one attacker aimed at
/// P0 and a second Walker aimed at P0's Jace that Displacer Kitten blinks, the
/// sole live legal attacker is forced onto Queen Allenal's Soldier with no
/// EntryBlockingAttackerChoice prompt. Mirror Match's Oracle text gives the stale
/// Jace attacker no copy; the engine still creates one (a pre-existing filter
/// gap), and this test pins only that it enters unblocking (CR 506.3e).
#[test]
fn mirror_match_blinked_planeswalker_attacker_sole_live_attacker_is_forced_without_prompt() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_p0 = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_jace = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let jace = scenario.add_real_card(P0, "Jace Beleren", Zone::Battlefield, db);
    let _queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
    let _kitten = scenario.add_real_card(P0, "Displacer Kitten", Zone::Battlefield, db);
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
            (attacker_p0, AttackTarget::Player(P0)),
            (attacker_jace, AttackTarget::Planeswalker(jace)),
        ],
    );
    let jace_incarnation = runner.state().objects[&jace].incarnation;
    let context = "Mirror Match sole live attacker after the Jace blink";
    let prompt = cast_mirror_match_and_blink_jace(&mut runner, mirror, &islands, jace);
    assert!(
        prompt.is_none(),
        "{context}: the sole live legal attacker must be forced without an EntryBlockingAttackerChoice prompt, got {prompt:?}"
    );
    assert_ne!(
        runner.state().objects[&jace].incarnation,
        jace_incarnation,
        "{context}: CR 400.7: Displacer Kitten returned Jace as a new object"
    );
    assert_mirror_match_finished_without_parked_state(&runner, mirror, context);
    {
        let combat = runner
            .state()
            .combat
            .as_ref()
            .expect("combat must still be active");
        assert!(
            combat
                .attackers
                .iter()
                .any(|info| info.object_id == attacker_jace),
            "{context}: reach guard: the Jace attacker is still listed in combat"
        );
    }
    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        3,
        "{context}: two Walker copies plus Queen Allenal's Soldier, got {tokens:?}"
    );
    let soldier = only_token_subtype(&runner, P0, "Soldier", context);
    assert!(
        runner.state().objects[&soldier].is_token,
        "{context}: reach guard: Queen Allenal's Soldier entered"
    );
    assert_eq!(
        blocking_attackers_of(&runner, soldier),
        vec![attacker_p0],
        "{context}: the Soldier is forced to block the sole live legal attacker"
    );
    let walkers = token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME);
    assert_eq!(
        walkers.len(),
        2,
        "{context}: reach guard: two Walker copies, got {walkers:?}"
    );
    let p0_copy = walkers
        .iter()
        .copied()
        .find(|copy| blocking_attackers_of(&runner, *copy) == vec![attacker_p0])
        .expect("the P0 Walker's pinned copy blocks it");
    let jace_copy = walkers
        .iter()
        .copied()
        .find(|copy| *copy != p0_copy)
        .expect("the second copy is the Jace attacker's");
    assert_not_blocking(
        &runner,
        jace_copy,
        &format!("{context}: the copy pinned to the attacker whose Jace blinked enters unblocking"),
    );
    assert_sorted_sets_equal(
        &blockers_of(&runner, attacker_p0),
        &[p0_copy, soldier],
        &format!("{context}: the P0 Walker is blocked by its copy and the Soldier"),
    );
    assert!(
        blockers_of(&runner, attacker_jace).is_empty(),
        "{context}: the stale Jace attacker has no blocker, got {:?}",
        blockers_of(&runner, attacker_jace)
    );
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must still be active");
    let jace_attacker = combat
        .attackers
        .iter()
        .find(|info| info.object_id == attacker_jace)
        .expect("the Jace attacker is still listed in combat");
    assert!(
        !jace_attacker.blocked,
        "{context}: the stale Jace attacker must not be marked blocked"
    );
    assert_attacker_blocked(&runner, attacker_p0, context);

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        &format!("{context}: all three tokens are exiled at end of combat"),
    );
}

// fails if place_blocking (combat.rs) stops applying the shared entry_blocking_attacker_is_live check to named-pin callers: Brimaz's Cat token adds a second block on the Walker whose Jace blinked.
/// CR 509.4 + CR 506.3e + CR 506.4c + CR 400.7: Brimaz's blocks trigger creates
/// a Cat Soldier token blocking the Walker Brimaz blocked. Displacer Kitten's
/// trigger (from casting Fog) resolves above Brimaz's trigger and blinks the
/// Jace that Walker was attacking, so the Walker is no longer attacking
/// anything when Brimaz's trigger creates the Cat. The named pin's token must
/// enter without blocking; Brimaz's declared block itself remains.
#[test]
fn brimaz_blocking_token_pinned_to_blinked_planeswalker_attacker_enters_unblocking() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let walker = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    let jace = scenario.add_real_card(P0, "Jace Beleren", Zone::Battlefield, db);
    let brimaz = scenario.add_real_card(P0, "Brimaz, King of Oreskos", Zone::Battlefield, db);
    let _kitten = scenario.add_real_card(P0, "Displacer Kitten", Zone::Battlefield, db);
    let fog = scenario.add_real_card(P0, "Fog", Zone::Hand, db);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(walker, AttackTarget::Planeswalker(jace))])
        .expect("P1 attacks P0's Jace with the Walker");
    let context = "Brimaz named pin after the Jace blink";
    let mut declared = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .declare_blockers(&[(brimaz, walker)])
                    .expect("P0 declares Brimaz blocking the Walker");
                declared = true;
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the declare blockers step");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            other => panic!("{context}: unexpected prompt before declare blockers: {other:?}"),
        }
    }
    assert!(declared, "{context}: reached the declare blockers prompt");
    let jace_incarnation = runner.state().objects[&jace].incarnation;
    let mut cast_fog = false;
    let mut chose_blink_target = false;
    let mut settled = false;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(jace)),
                    })
                    .expect("target Jace Beleren with Displacer Kitten's trigger");
                chose_blink_target = true;
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            WaitingFor::Priority { player } if !cast_fog && player == P0 => {
                runner
                    .act(GameAction::ActivateAbility {
                        source_id: forest,
                        ability_index: 0,
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .expect("activate Forest for green mana");
                let card_id = runner.state().objects[&fog].card_id;
                runner
                    .act(GameAction::CastSpell {
                        object_id: fog,
                        card_id,
                        targets: Vec::new(),
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .expect("cast Fog above Brimaz's blocks trigger, triggering Displacer Kitten");
                cast_fog = true;
            }
            WaitingFor::Priority { .. }
                if cast_fog
                    && runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty()
                    && runner.state().objects[&fog].zone == Zone::Graveyard =>
            {
                assert!(
                    chose_blink_target,
                    "{context}: Displacer Kitten's trigger must have targeted and blinked Jace"
                );
                settled = true;
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Fog and Brimaz's trigger resolve");
            }
            other => panic!(
                "{context}: unexpected prompt while resolving Fog and Brimaz's trigger: {other:?}"
            ),
        }
    }
    assert!(
        settled,
        "{context}: the stack and resolution stack must settle to empty"
    );
    assert!(cast_fog, "{context}: Fog was cast above Brimaz's trigger");
    assert_ne!(
        runner.state().objects[&jace].incarnation,
        jace_incarnation,
        "{context}: CR 400.7: Displacer Kitten returned Jace as a new object"
    );
    let cat = only_token_subtype(&runner, P0, "Cat", context);
    assert!(
        runner.state().objects[&cat].is_token,
        "{context}: reach guard: Brimaz's blocks trigger created its Cat Soldier token"
    );
    assert_eq!(
        blocking_attackers_of(&runner, brimaz),
        vec![walker],
        "{context}: Brimaz's declared block stands"
    );
    assert_not_blocking(
        &runner,
        cat,
        &format!("{context}: the Cat's named pin to an attacker no longer attacking anything adds no block"),
    );
    assert_eq!(
        blockers_of(&runner, walker),
        vec![brimaz],
        "{context}: only Brimaz blocks the Walker"
    );
    assert_attacker_blocked(&runner, walker, context);
}

// fails if the Academy Manufactor ensure_specs branch in replacement.rs stops replacing the primary copy or stops transferring blocking onto all three replaced batches.
/// CR 614.1a + CR 614.6 + CR 111.10a + CR 111.10b + CR 111.10f + CR 509.4 +
/// CR 613.1 + CR 614.12 + CR 616.1f: P1 attacks with Tough Cookie (a Food
/// Golem artifact creature, 2/2). P0 controls Academy Manufactor, March of the
/// Machines (animating MV-0 artifacts to 0/0 artifact creatures), and Glorious
/// Anthem (+1/+1 so they survive as 1/1 creatures). Mirror Match proposes a
/// copy of Tough Cookie blocking Tough Cookie and exiled at end of combat;
/// Academy Manufactor fully replaces the event with 1 predefined Food, 1
/// predefined Clue, and 1 predefined Treasure — NO Tough Cookie copy is
/// created and NO Tough Cookie ETB trigger fires. All three replaced tokens
/// inherit the creating instruction's blocking pin and end-of-combat exile,
/// block Tough Cookie as animated 1/1 creatures with no prompt, and are all
/// exiled at end of combat leaving 0 P0 tokens on the battlefield.
#[test]
fn mirror_match_academy_manufactor_added_clue_and_treasure_keep_the_blocking_instruction() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P1, "Tough Cookie", Zone::Battlefield, db);
    let _manufactor = scenario.add_real_card(P0, "Academy Manufactor", Zone::Battlefield, db);
    let _march = scenario.add_real_card(P0, "March of the Machines", Zone::Battlefield, db);
    let _anthem = scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let fog = scenario.add_real_card(P0, "Fog", Zone::Hand, db);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    reach_caster_priority_in_declare_blockers(&mut runner, &[(attacker, AttackTarget::Player(P0))]);
    activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);
    let context = "Academy Manufactor full replacement Clue/Food/Treasure blocking";
    assert_mirror_match_finished_without_parked_state(&runner, mirror, context);

    // CR 614.6 + CR 707.2: Tough Cookie copy must be fully replaced — no Tough
    // Cookie token, no Golem subtype, and no Tough Cookie ETB trigger.
    let p0_tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|obj| obj.is_token && obj.controller == P0)
        .collect();
    assert!(
        p0_tokens.iter().all(|obj| obj.name != "Tough Cookie"),
        "{context}: Tough Cookie copy must not survive Manufactor replacement"
    );
    assert!(
        p0_tokens
            .iter()
            .all(|obj| !obj.card_types.subtypes.iter().any(|s| s == "Golem")),
        "{context}: Golem subtype must not survive Manufactor replacement"
    );
    assert!(
        runner.state().stack.is_empty(),
        "{context}: replaced Tough Cookie copy must not queue an ETB Food trigger"
    );

    let blockers = blockers_of(&runner, attacker);
    assert_eq!(
        blockers.len(),
        3,
        "{context}: the replaced Food, Clue and Treasure all block Tough Cookie, got {blockers:?}"
    );
    let find_blocker = |expected: &str| {
        blockers
            .iter()
            .copied()
            .find(|token| {
                runner.state().objects[token]
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == expected)
            })
            .unwrap_or_else(|| {
                panic!("{context}: the replaced {expected} token must block, got {blockers:?}")
            })
    };
    let food = find_blocker("Food");
    let clue = find_blocker("Clue");
    let treasure = find_blocker("Treasure");
    assert_sorted_sets_equal(
        &blockers,
        &[food, clue, treasure],
        &format!("{context}: Tough Cookie is blocked by the predefined Food, Clue and Treasure"),
    );
    for (name, token) in [
        ("Food Token", food),
        ("Clue Token", clue),
        ("Treasure Token", treasure),
    ] {
        let object = &runner.state().objects[&token];
        assert!(object.is_token, "{context}: the {name} is a token");
        assert_eq!(object.controller, P0, "{context}: P0 controls the {name}");
        assert!(
            object.card_types.core_types.contains(&CoreType::Creature),
            "{context}: reach guard: March of the Machines makes the {name} a creature, got {:?}",
            object.card_types.core_types
        );
        // MV 0 under March of the Machines + Glorious Anthem (+1/+1) = 1/1
        // (distinct from Tough Cookie's 2/2 + 1/1 = 3/3!).
        assert_eq!(
            object.toughness(Reader::Outside),
            Some(1),
            "{context}: predefined {name} animated by March + Anthem must have toughness 1 (not Tough Cookie's 3)"
        );
        assert_eq!(
            blocking_attackers_of(&runner, token),
            vec![attacker],
            "{context}: the replaced {name} blocks Tough Cookie"
        );
    }
    assert_attacker_blocked(&runner, attacker, context);

    // Fog keeps the blocking tokens alive through combat damage so the
    // end-of-combat exile is observed for all three.
    pass_priority_to(&mut runner, P0, context);
    runner
        .act(GameAction::ActivateAbility {
            source_id: forest,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Forest for green mana");
    let fog_outcome = runner.cast(fog).resolve();
    assert_eq!(
        fog_outcome.zone_of(fog),
        Zone::Graveyard,
        "{context}: reach guard: Fog resolved before combat damage"
    );
    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    let mut expected_exiled = vec![food, clue, treasure];
    expected_exiled.sort();
    assert_sorted_sets_equal(
        &exiled,
        &expected_exiled,
        &format!(
            "{context}: Mirror Match exiles the replaced Food, Clue and Treasure at end of combat"
        ),
    );
    for token in &expected_exiled {
        assert!(
            runner
                .state()
                .objects
                .get(token)
                .is_none_or(|object| object.zone != Zone::Battlefield),
            "{context}: the exiled token {token:?} is gone from the battlefield"
        );
    }
    let remaining_p0_tokens = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|obj| obj.is_token && obj.controller == P0)
        .count();
    assert_eq!(
        remaining_p0_tokens, 0,
        "{context}: no ETB tokens were created by a Tough Cookie copy"
    );
}

// fails if choose_entry_blocking_attacker_or_enter (combat.rs) stops marking the entrant before its creature check: the Food is not yet a creature, gets no prompt and never blocks.
/// CR 506.3a + CR 509.4 + CR 613.1: Peregrin Took adds one Food to the whole
/// Mirror Match event, whose two batches pin different attackers, so P0 chooses
/// what it blocks. The Food is a creature only through March of the Machines,
/// and Glorious Anthem keeps it alive.
#[test]
fn mirror_match_peregrin_took_animated_food_prompts_for_its_attacker() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
    let attacker_b = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
    scenario.add_real_card(P0, "Peregrin Took", Zone::Battlefield, db);
    scenario.add_real_card(P0, "March of the Machines", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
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
    let context = "Peregrin Took animated Food";

    let (food, valid) = expect_blocking_attacker_choice(&runner, context);
    assert_sorted_sets_equal(&valid, &[attacker_a, attacker_b], context);
    answer_blocking_attacker_choice(&mut runner, attacker_b, context);
    settle_mirror_match_after_blocking_answers(&mut runner, context);
    assert_eq!(
        blocking_attackers_of(&runner, food),
        vec![attacker_b],
        "{context}: the Food blocks the chosen attacker"
    );
}

/// CR 509.4 + pre-change save compatibility: a `TokenSpec` serialized at the
/// base commit (before `blocking_choice` existed) carries only the pinned
/// attacker id and incarnation. It must deserialize with the pin intact and
/// `blocking_choice == Pinned`, and re-serialize without a `blocking_choice` key.
#[test]
fn frozen_pre_change_token_spec_json_loads_as_pinned() {
    let old_token_spec = r#"{
        "characteristics": {
            "display_name": "Soldier",
            "power": 1,
            "toughness": 1,
            "core_types": ["Creature"],
            "subtypes": ["Soldier"],
            "supertypes": [],
            "colors": ["White"],
            "keywords": []
        },
        "script_name": "Soldier",
        "static_abilities": [],
        "enter_with_counters": [],
        "tapped": false,
        "enters_attacking": false,
        "sacrifice_at": null,
        "source_id": 3,
        "controller": 0,
        "blocking_attacker": 7,
        "blocking_attacker_incarnation": 4
    }"#;
    let spec: TokenSpec = serde_json::from_str(old_token_spec)
        .expect("pre-change TokenSpec JSON without blocking_choice must load");
    assert_eq!(spec.blocking_attacker, Some(ObjectId(7)));
    assert_eq!(spec.blocking_attacker_incarnation, Some(4));
    assert_eq!(spec.blocking_choice, TokenBlockingChoice::Pinned);
    assert_eq!(
        spec.blocking_attacker_ref(),
        Some(ObjectIncarnationRef::of(ObjectId(7), 4)),
        "the pinned attacker id and incarnation survive the load"
    );
    let reserialized = serde_json::to_value(&spec).expect("reserialize loaded TokenSpec");
    assert!(
        reserialized.get("blocking_choice").is_none(),
        "Pinned is omitted from the wire: {reserialized}"
    );
    assert_eq!(reserialized["blocking_attacker"], serde_json::json!(7));
}

/// CR 509.4 + pre-change save compatibility: a `CopyTokenSpec` serialized at
/// the base commit (before `blocking_choice` existed) with a pinned attacker
/// must load with `blocking_choice == Pinned` and the attacker pin intact, and
/// must not write `blocking_choice` back for the default state.
#[test]
fn frozen_pre_change_copy_token_spec_json_loads_as_pinned() {
    let old_copy_token_spec = r#"{
        "values": {
            "name": "Yoked Ox",
            "mana_cost": {"type": "Cost", "shards": ["White"], "generic": 0},
            "color": ["White"],
            "card_types": {"supertypes": [], "core_types": ["Creature"], "subtypes": ["Ox"]},
            "power": 0,
            "toughness": 4,
            "loyalty": null,
            "keywords": [],
            "abilities": [],
            "trigger_definitions": [],
            "trigger_printed_origins": [],
            "replacement_definitions": [],
            "static_definitions": [],
            "name_origin": "Source"
        },
        "display_source": "Card",
        "printed_ref": null,
        "token_image_ref": null,
        "token_art": null,
        "tapped": false,
        "enters_attacking": false,
        "blocking_attacker": {"object_id": 7, "incarnation": 4},
        "source_id": 3,
        "controller": 0
    }"#;
    let copy: CopyTokenSpec = serde_json::from_str(old_copy_token_spec)
        .expect("pre-change CopyTokenSpec JSON without blocking_choice must load");
    assert_eq!(
        copy.blocking_attacker,
        Some(ObjectIncarnationRef::of(ObjectId(7), 4))
    );
    assert_eq!(copy.blocking_choice, TokenBlockingChoice::Pinned);
    let reserialized = serde_json::to_value(&copy).expect("reserialize loaded CopyTokenSpec");
    assert!(
        reserialized.get("blocking_choice").is_none(),
        "Pinned is omitted from the wire: {reserialized}"
    );
    assert_eq!(
        reserialized["blocking_attacker"],
        serde_json::json!({"object_id": 7, "incarnation": 4})
    );
}

/// CR 509.4 + CR 614.12a + pre-change save compatibility: a paused mid-entry
/// `PendingTokenBattlefieldEntry` serialized at the base commit carries the
/// bound attacker incarnation but no `blocking_choice`. It must load with the
/// pin intact and `blocking_choice == Pinned`, and re-serialize without
/// `blocking_choice`.
#[test]
fn frozen_pre_change_pending_token_battlefield_entry_json_loads_as_pinned() {
    let old_pending = r#"{
        "object_id": 11,
        "name": "Yoked Ox",
        "source_id": 3,
        "blocking_attacker": {"object_id": 7, "incarnation": 4}
    }"#;
    let pending: PendingTokenBattlefieldEntry = serde_json::from_str(old_pending)
        .expect("pre-change PendingTokenBattlefieldEntry JSON without blocking_choice must load");
    assert_eq!(pending.object_id, ObjectId(11));
    assert_eq!(
        pending.blocking_attacker,
        Some(ObjectIncarnationRef::of(ObjectId(7), 4))
    );
    assert_eq!(pending.blocking_choice, TokenBlockingChoice::Pinned);
    let reserialized =
        serde_json::to_value(&pending).expect("reserialize loaded PendingTokenBattlefieldEntry");
    assert!(
        reserialized.get("blocking_choice").is_none(),
        "Pinned is omitted from the wire: {reserialized}"
    );
    assert_eq!(
        reserialized["blocking_attacker"],
        serde_json::json!({"object_id": 7, "incarnation": 4})
    );
}

const MINION: &str = "Minion of the Wastes";
const COPTER: &str = "Smuggler's Copter";
const MYSTIC_REFLECTION: &str = "Mystic Reflection";
const DREADMAW: &str = "Colossal Dreadmaw";
const ELDRAZI_MONUMENT: &str = "Eldrazi Monument";
/// Life P0 pays for each Minion copy: a 5/5 survives combat with a 3/3 attacker,
/// so only Mirror Match's delayed trigger can remove the copy.
const MINION_PAYMENT: u32 = 5;

/// P1's attackers against P0's Mirror Match, in P0's cast window of the declare
/// blockers step.
struct MirrorMatchBoard {
    runner: GameRunner,
    mirror: ObjectId,
    islands: Vec<ObjectId>,
    /// Same order as the names the board was built from, which is also the
    /// battlefield order Mirror Match enumerates its attackers in.
    attackers: Vec<ObjectId>,
}

/// Put a printed permanent onto the battlefield as one that entered on an earlier
/// turn. Minion of the Wastes is seated from its printed text, because
/// `add_real_card` cannot answer the payment its entry asks for.
fn add_seated_permanent(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    db: &CardDatabase,
) -> ObjectId {
    if name == MINION {
        let text = db
            .get_face_by_name(MINION)
            .and_then(|face| face.oracle_text.clone())
            .expect("Minion of the Wastes has printed text");
        scenario
            .add_creature_from_oracle(player, MINION, 0, 0, &text)
            .id()
    } else {
        scenario.add_real_card(player, name, Zone::Battlefield, db)
    }
}

/// Put `attackers` (P1) and `permanents` (P0) onto the battlefield from their
/// printed cards, crew any Vehicle attacker, resolve P1's Mystic Reflection on
/// P1's copy of `mystic_choice` when one is named, attack P0 with every
/// attacker, and stop at P0's priority in the declare blockers step.
fn mirror_match_board(
    attackers: &[&str],
    permanents: &[&str],
    mystic_choice: Option<&str>,
) -> MirrorMatchBoard {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 60);
    let attacker_ids: Vec<ObjectId> = attackers
        .iter()
        .map(|name| add_seated_permanent(&mut scenario, P1, name, db))
        .collect();
    let crewer = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    for name in permanents {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mystic = mystic_choice.map(|name| {
        let chosen = add_seated_permanent(&mut scenario, P1, name, db);
        let mystic = scenario.add_real_card(P1, MYSTIC_REFLECTION, Zone::Hand, db);
        scenario.with_mana_pool(
            P1,
            (0..6)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        (mystic, chosen)
    });
    let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        // The fixtures on the battlefield entered on an earlier turn: a Minion
        // remembers 3 life paid, a Faithful Watchdog its three counters.
        for (_, object) in state.objects.iter_mut() {
            if object.zone != Zone::Battlefield {
                continue;
            }
            match object.name.as_str() {
                MINION => object.chosen_attributes.push(ChosenAttribute::Number(3)),
                "Faithful Watchdog" => {
                    object
                        .counters_mut(Reader::Outside)
                        .insert(CounterType::Plus1Plus1, 3);
                }
                _ => {}
            }
        }
        state.layers_dirty.mark_full();
    }

    if let Some((mystic, chosen)) = mystic {
        runner.cast(mystic).target_object(chosen).resolve();
        assert_eq!(
            runner.state().objects[&mystic].zone,
            Zone::Graveyard,
            "reach guard: Mystic Reflection resolved before combat"
        );
    }
    for (vehicle, name) in attacker_ids.iter().zip(attackers) {
        if *name != COPTER {
            continue;
        }
        for creature_ids in [vec![], vec![crewer]] {
            runner
                .act(GameAction::CrewVehicle {
                    vehicle_id: *vehicle,
                    creature_ids,
                })
                .expect("crew the Copter with Grizzly Bears");
        }
        runner.advance_until_stack_empty();
        assert!(
            is_creature(&runner, *vehicle),
            "reach guard: the crewed Copter is a creature"
        );
    }

    let attacks: Vec<_> = attacker_ids
        .iter()
        .map(|attacker| (*attacker, AttackTarget::Player(P0)))
        .collect();
    reach_caster_priority_in_declare_blockers(&mut runner, &attacks);
    MirrorMatchBoard {
        runner,
        mirror,
        islands,
        attackers: attacker_ids,
    }
}

fn is_creature(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

/// The Minion copy whose "pay any amount of life" is being asked of P0.
fn expect_minion_payment(runner: &GameRunner, context: &str) -> ObjectId {
    match runner.state().waiting_for {
        WaitingFor::PayAmountChoice {
            player, source_id, ..
        } => {
            assert_eq!(player, P0, "{context}: the copy's controller pays");
            source_id
        }
        ref other => panic!("{context}: expected a copied entry payment, got {other:?}"),
    }
}

fn pay_for_minion(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::SubmitPayAmount {
            amount: MINION_PAYMENT,
        })
        .expect("answer the copied entry payment")
        .events
}

/// Answer every remaining copied payment, and every CR 616.1 order with its first
/// candidate, until Mirror Match has finished. Returns how many payments were made.
fn settle_minion_payments(runner: &mut GameRunner, context: &str) -> usize {
    let mut payments = 0;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::PayAmountChoice { .. } => {
                expect_minion_payment(runner, context);
                pay_for_minion(runner);
                payments += 1;
            }
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::Order,
                ..
            } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("order the replacements");
            }
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && runner.state().resolution_stack.is_empty() =>
            {
                return payments;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("{context}: unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("{context}: Mirror Match did not settle");
}

/// CR 509.3c + CR 509.3d: the entering blocker's attacker "becomes blocked", published by the
/// action that completed the entry.
fn assert_became_blocked_by(
    events: &[GameEvent],
    attacker: ObjectId,
    blocker: ObjectId,
    context: &str,
) {
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::AttackerBecameBlocked { attacker: got, .. } if *got == attacker
            ))
            .count(),
        1,
        "{context}: the attacker becomes blocked exactly once"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::AttackerBecameBlockedByFilteredBlocker { attacker: got, blocker: by }
                    if *got == attacker && *by == blocker
            ))
            .count(),
        1,
        "{context}: the attacker becomes blocked by this creature exactly once"
    );
}

/// "Exile those tokens at end of combat": `tokens` is the whole produced set, each
/// survives until the delayed trigger, and that trigger puts each one into exile.
/// The zone is read from the turn's zone-change record, because a token in exile
/// ceases to exist at the next state-based check (CR 111.7).
fn assert_whole_batch_is_exiled_at_end_of_combat(
    runner: &mut GameRunner,
    tokens: &[ObjectId],
    context: &str,
) {
    assert_sorted_sets_equal(
        &has_token_controlled_by(runner, P0),
        tokens,
        &format!("{context}: the produced set is on the battlefield"),
    );
    let exiled = advance_to_postcombat_main_collecting_exile(runner);
    assert_sorted_sets_equal(
        &exiled,
        tokens,
        &format!("{context}: the delayed trigger exiles the whole produced set"),
    );
    for token in tokens {
        let moves: Vec<_> = runner
            .state()
            .zone_changes_this_turn
            .iter()
            .filter(|record| {
                record.object_id == *token && record.from_zone == Some(Zone::Battlefield)
            })
            .map(|record| record.to_zone)
            .collect();
        assert_eq!(
            moves,
            vec![Zone::Exile],
            "{context}: token {token:?} left the battlefield once, for exile"
        );
        assert!(
            !runner.state().battlefield.contains(token),
            "{context}: token {token:?} is gone from the battlefield"
        );
    }
}

/// CR 614.12a + CR 509.3d + CR 509.4: a copy of Minion of the Wastes asks for its
/// "As this creature enters, pay any amount of life" before it enters. The block is
/// established when the answered copy enters, not before, and exactly once.
#[test]
fn mirror_match_copied_entry_payment_keeps_the_entering_block() {
    let context = "one Minion";
    let mut board = mirror_match_board(&[MINION], &[], None);
    let runner = &mut board.runner;
    let minion = board.attackers[0];
    activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);

    let copy = expect_minion_payment(runner, context);
    assert!(
        has_token_controlled_by(runner, P0).is_empty(),
        "{context}: the copy has not entered while its payment is unanswered"
    );
    assert!(
        blockers_of(runner, minion).is_empty(),
        "{context}: nothing blocks before the copy enters"
    );

    let events = pay_for_minion(runner);
    assert_became_blocked_by(&events, minion, copy, context);
    settle_without_replacement_prompt(runner, context);
    assert_blocking(runner, copy, minion, context);
    let object = &runner.state().objects[&copy];
    assert_eq!(object.name, MINION);
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(5), Some(5)),
        "{context}: the copy remembers its own payment"
    );
    assert_whole_batch_is_exiled_at_end_of_combat(runner, &[copy], context);
}

/// CR 616.1 + CR 122.6a + CR 509.4: a copy of Faithful Watchdog under Hardened Scales
/// and Branching Evolution pauses for the order of the two counter replacements. The
/// block is established once the answered copy has entered.
#[test]
fn mirror_match_counter_order_pause_keeps_the_entering_block() {
    let context = "Watchdog counters";
    let mut board = mirror_match_board(
        &["Faithful Watchdog"],
        &["Hardened Scales", "Branching Evolution"],
        None,
    );
    let runner = &mut board.runner;
    let watchdog = board.attackers[0];
    activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);

    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            candidates, kind, ..
        } => {
            assert_eq!(*kind, ReplacementChoiceKind::Order);
            assert_eq!(candidates.len(), 2, "{context}: both replacements compete");
        }
        other => panic!("{context}: expected the counter order prompt, got {other:?}"),
    }
    assert!(
        blockers_of(runner, watchdog).is_empty(),
        "{context}: nothing blocks before the copy has entered"
    );

    let events = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("order the counter replacements")
        .events;
    settle_without_replacement_prompt(runner, context);
    let copy = only_token_controlled_by(runner, P0, context);
    assert_became_blocked_by(&events, watchdog, copy, context);
    assert_blocking(runner, copy, watchdog, context);
    assert_whole_batch_is_exiled_at_end_of_combat(runner, &[copy], context);
}

/// CR 608.2c + CR 614.12a: Mirror Match's copies are one batch. When the Minion copy
/// parks, the ordinary copy and the delayed exile wait in the same batch, whichever
/// of the two attackers comes first.
#[test]
fn mirror_match_minion_and_ordinary_copy_share_one_batch_in_either_order() {
    for names in [[MINION, ATTACKER_NAME], [ATTACKER_NAME, MINION]] {
        let context = format!("{names:?}");
        let mut board = mirror_match_board(&names, &[], None);
        let runner = &mut board.runner;
        activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);

        expect_minion_payment(runner, &context);
        assert!(
            token_ids_with_name(runner, P0, MINION).is_empty(),
            "{context}: the Minion copy has not entered yet"
        );
        assert_eq!(
            token_ids_with_name(runner, P0, ATTACKER_NAME).len(),
            usize::from(names[0] == ATTACKER_NAME),
            "{context}: a later copy waits for the parked one"
        );

        assert_eq!(settle_minion_payments(runner, &context), 1);
        let mut copies = Vec::new();
        for (attacker, name) in board.attackers.iter().zip(names) {
            let copy = only_token_name(runner, P0, name, &context);
            assert_blocking(runner, copy, *attacker, &context);
            copies.push(copy);
        }
        assert_eq!(
            runner.state().last_created_token_ids,
            copies,
            "{context}: \"those tokens\" names the whole batch in creation order"
        );
        assert_whole_batch_is_exiled_at_end_of_combat(runner, &copies, &context);
    }
}

/// CR 614.12a + CR 603.7a: two Minion copies park one after the other. The second is
/// not asked for before the first has entered, each blocks its own attacker, and the
/// end-of-combat trigger exiles both.
#[test]
fn mirror_match_two_parked_minion_copies_keep_one_batch_through_exile() {
    let context = "two Minions";
    let mut board = mirror_match_board(&[MINION, MINION], &[], None);
    let runner = &mut board.runner;
    let [first, second] = board.attackers[..] else {
        panic!("two attackers");
    };
    activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);

    let first_copy = expect_minion_payment(runner, context);
    assert!(
        has_token_controlled_by(runner, P0).is_empty(),
        "{context}: neither copy has entered while the first payment is open"
    );
    let events = pay_for_minion(runner);
    assert_became_blocked_by(&events, first, first_copy, context);

    let second_copy = expect_minion_payment(runner, context);
    assert_ne!(
        first_copy, second_copy,
        "{context}: each copy pays for itself"
    );
    assert_blocking(runner, first_copy, first, context);
    assert!(
        blockers_of(runner, second).is_empty(),
        "{context}: the second attacker is unblocked while its copy is parked"
    );
    let events = pay_for_minion(runner);
    assert_became_blocked_by(&events, second, second_copy, context);
    settle_without_replacement_prompt(runner, context);

    assert_blocking(runner, first_copy, first, context);
    assert_blocking(runner, second_copy, second, context);
    assert_whole_batch_is_exiled_at_end_of_combat(runner, &[first_copy, second_copy], context);
}

/// CR 614.12a + CR 614.1a + CR 509.4: replacements that add tokens to an event whose
/// copies also park. Chatterfang adds one Squirrel for each Minion copy, Parallel
/// Lives a second Minion copy for each attacker, and every one of them blocks the
/// attacker its batch copies.
#[test]
fn mirror_match_parked_copies_with_token_adding_replacements_keep_every_block() {
    for (permanent, payments, minions) in [(CHATTERFANG, 2, 1), ("Parallel Lives", 4, 2)] {
        let context = format!("two Minions with {permanent}");
        let mut board = mirror_match_board(&[MINION, MINION], &[permanent, ELDRAZI_MONUMENT], None);
        let runner = &mut board.runner;
        activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);
        assert_eq!(settle_minion_payments(runner, &context), payments);

        let tokens = has_token_controlled_by(runner, P0);
        assert_eq!(tokens.len(), 4, "{context}: got {tokens:?}");
        for attacker in &board.attackers {
            let blockers = blockers_of(runner, *attacker);
            assert_eq!(blockers.len(), 2, "{context}: two tokens block each Minion");
            assert_eq!(
                blockers
                    .iter()
                    .filter(|id| runner.state().objects[id].name == MINION)
                    .count(),
                minions,
                "{context}: the added token belongs to this attacker's batch"
            );
            for blocker in blockers {
                assert_eq!(blocking_attackers_of(runner, blocker), vec![*attacker]);
            }
        }
        assert_whole_batch_is_exiled_at_end_of_combat(runner, &tokens, &context);
    }
}

/// CR 614.6 + CR 614.12 + CR 509.4: Mystic Reflection changes what the copies enter
/// as, not what they block. Both copies enter in one event, so both are changed, and
/// a rewritten copy that then asks for its own "as enters" payment (Minion of the
/// Wastes) keeps the block across that pause too.
#[test]
fn mirror_match_mystic_reflection_copies_keep_the_entering_block() {
    for (chosen, payments) in [(DREADMAW, 0), (MINION, 2)] {
        let context = format!("Mystic Reflection on {chosen}");
        let mut board =
            mirror_match_board(&[ATTACKER_NAME, SECOND_ATTACKER_NAME], &[], Some(chosen));
        let runner = &mut board.runner;
        activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);
        assert_eq!(
            settle_minion_payments(runner, &context),
            payments,
            "{context}"
        );

        let copies = token_ids_with_name(runner, P0, chosen);
        assert_eq!(copies.len(), 2, "{context}: both entrants are changed");
        let mut blockers = Vec::new();
        for attacker in &board.attackers {
            let [blocker] = blockers_of(runner, *attacker)[..] else {
                panic!("{context}: exactly one copy blocks each attacker");
            };
            assert_blocking(runner, blocker, *attacker, &context);
            blockers.push(blocker);
        }
        assert_sorted_sets_equal(&blockers, &copies, &context);
        assert_whole_batch_is_exiled_at_end_of_combat(runner, &copies, &context);
    }
}

/// CR 707.2 + CR 506.3a + CR 509.4 + CR 614.5: the copy of a crewed Smuggler's Copter
/// is not a creature, so it does not block, but every creature token the replacements
/// add does, and the whole produced set is exiled. Two Chatterfangs make three
/// Squirrels: the second adds one for the copy and one for the first's Squirrel.
/// Mystic Reflection changes each Squirrel, a creature, and not the Vehicle.
#[test]
fn mirror_match_crewed_copter_added_creatures_block_and_the_whole_set_is_exiled() {
    for (chatterfangs, mystic_choice, added_name) in [
        (1, None, "Squirrel Token"),
        (2, None, "Squirrel Token"),
        (1, Some(DREADMAW), DREADMAW),
        (2, Some(DREADMAW), DREADMAW),
    ] {
        let context = format!("Copter, {chatterfangs} Chatterfang(s), Mystic {mystic_choice:?}");
        // Eldrazi Monument keeps every added creature alive through combat damage.
        // Mirror Gallery ("The \"legend rule\" doesn't apply.") keeps both Chatterfangs.
        let mut permanents = vec![ELDRAZI_MONUMENT, "Mirror Gallery"];
        permanents.extend(std::iter::repeat_n(CHATTERFANG, chatterfangs));
        let mut board = mirror_match_board(&[COPTER], &permanents, mystic_choice);
        let runner = &mut board.runner;
        let copter = board.attackers[0];
        activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);
        assert_eq!(settle_minion_payments(runner, &context), 0);

        let copy = only_token_name(runner, P0, COPTER, &context);
        assert!(
            !is_creature(runner, copy),
            "{context}: the crewed state is not copied"
        );
        assert_not_blocking(runner, copy, &context);

        let added = token_ids_with_name(runner, P0, added_name);
        assert_eq!(added.len(), (1 << chatterfangs) - 1, "{context}");
        assert_sorted_sets_equal(
            &blockers_of(runner, copter),
            &added,
            &format!("{context}: every added creature blocks the Copter"),
        );
        for blocker in &added {
            assert_eq!(blocking_attackers_of(runner, *blocker), vec![copter]);
        }
        assert_attacker_blocked(runner, copter, &context);

        let mut produced = added;
        produced.push(copy);
        assert_whole_batch_is_exiled_at_end_of_combat(runner, &produced, &context);
    }
}

/// CR 509.4 + CR 614.6: Queen Allenal's added Soldier blocks the attacker its
/// controller chooses. When an opponent's Mystic Reflection makes that Soldier enter
/// as a Colossal Dreadmaw, the choice still exists and is still P0's, not Mystic
/// Reflection's controller's.
#[test]
fn mirror_match_mystic_reflection_keeps_the_added_tokens_blocking_choice_with_its_controller() {
    let context = "Queen Allenal and an opponent's Mystic Reflection";
    let mut board = mirror_match_board(
        &[ATTACKER_NAME, SECOND_ATTACKER_NAME],
        &[QUEEN_ALLENAL],
        Some(DREADMAW),
    );
    let runner = &mut board.runner;
    let [first, second] = board.attackers[..] else {
        panic!("two attackers");
    };
    activate_islands_and_cast_mirror_match(runner, board.mirror, &board.islands);

    let (added, valid_attackers) = expect_blocking_attacker_choice(runner, context);
    assert_sorted_sets_equal(&valid_attackers, &[first, second], context);
    answer_blocking_attacker_choice(runner, second, context);
    settle_mirror_match_after_blocking_answers(runner, context);

    let tokens = token_ids_with_name(runner, P0, DREADMAW);
    assert_eq!(tokens.len(), 3, "{context}: all three entrants are changed");
    assert_eq!(blocking_attackers_of(runner, added), vec![second]);
    assert_eq!(blockers_of(runner, first).len(), 1, "{context}");
    assert_eq!(blockers_of(runner, second).len(), 2, "{context}");
    assert_whole_batch_is_exiled_at_end_of_combat(runner, &tokens, context);
}

/// Rewrite a serialized `CreateToken` batch (primary or appended) into the
/// exact shape 0.152.0 wrote after Mystic Reflection replaced `copy`: no
/// blocking intent on `copy`, `copy.controller` set to Mystic Reflection's
/// controller, and `copy.source_id` set to the floating replacement's source.
fn rewrite_batch_copy_to_0_152_mystic_reflection_shape(
    batch: &mut serde_json::Value,
    replacement_controller: PlayerId,
    replacement_source: ObjectId,
    context: &str,
) {
    let spec_controller = batch["spec"]["controller"].clone();
    let spec_source_id = batch["spec"]["source_id"].clone();
    let spec_has_pin = batch["spec"]["blocking_attacker"].is_number();
    let spec_has_open_choice = batch["spec"]
        .get("blocking_choice")
        .and_then(|v| v.as_str())
        == Some("ControllerChooses");
    assert!(
        spec_has_pin ^ spec_has_open_choice,
        "{context}: reach guard: batch spec must hold either a pin or ControllerChooses"
    );

    let copy = batch["copy"]
        .as_object_mut()
        .expect("rewritten batch carries a copy payload object");
    assert_eq!(
        copy.get("controller"),
        Some(&spec_controller),
        "{context}: reach guard: current writer sets copy.controller to spec.controller"
    );
    assert_eq!(
        copy.get("source_id"),
        Some(&spec_source_id),
        "{context}: reach guard: current writer sets copy.source_id to spec.source_id"
    );
    copy.insert(
        "controller".to_string(),
        serde_json::json!(replacement_controller),
    );
    copy.insert(
        "source_id".to_string(),
        serde_json::json!(replacement_source),
    );
    if spec_has_pin {
        assert!(
            copy.remove("blocking_attacker").is_some(),
            "{context}: reach guard: stripping copy.blocking_attacker simulates 0.152.0"
        );
    } else {
        assert!(
            copy.remove("blocking_choice").is_some(),
            "{context}: reach guard: stripping copy.blocking_choice simulates 0.152.0"
        );
    }
}

/// CR 509.4 + CR 614.6 + CR 616.1c: a save written in 0.152.0 while a later
/// replacement prompt (Authority of the Consuls + Archelos tapped/untapped
/// ordering) is open after Mystic Reflection applied carries the creating
/// instruction's blocking pin, controller, and source on `spec`, while `copy`
/// lacks the block and names Mystic Reflection's controller and replacement
/// source. Restoring that save through `PersistedGameState` (trusted envelope
/// or raw legacy JSON) and answering the prompt must still put the Faithful
/// Watchdog token onto the battlefield blocking the attacker, attributed to
/// Mirror Match, and exile it at end of combat.
#[test]
fn mirror_match_restored_0_152_mystic_reflection_replacement_prompt_keeps_the_block() {
    let db = shared_card_db().expect("integration card fixture must load");

    for use_trusted_envelope in [true, false] {
        let context = if use_trusted_envelope {
            "0.152.0 trusted save at Authority + Archelos prompt after Mystic Reflection"
        } else {
            "0.152.0 raw save at Authority + Archelos prompt after Mystic Reflection"
        };
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let chosen = scenario.add_real_card(P1, "Faithful Watchdog", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Authority of the Consuls", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Archelos, Lagoon Mystic", Zone::Battlefield, db);
        let mystic = scenario.add_real_card(P1, MYSTIC_REFLECTION, Zone::Hand, db);
        scenario.with_mana_pool(
            P1,
            (0..6)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
        let islands: Vec<ObjectId> = (0..6)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
            .collect();

        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P1;
            state.waiting_for = WaitingFor::Priority { player: P1 };
        }
        runner.cast(mystic).target_object(chosen).resolve();
        assert_eq!(
            runner.state().objects[&mystic].zone,
            Zone::Graveyard,
            "{context}: reach guard: Mystic Reflection resolved before combat"
        );
        reach_caster_priority_in_declare_blockers(
            &mut runner,
            &[(attacker, AttackTarget::Player(P0))],
        );
        activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);

        // Reach guard: Mystic Reflection already applied (CR 616.1c), leaving a
        // single-batch CreateToken event parked at the tapped/untapped ordering prompt.
        let WaitingFor::ReplacementChoice {
            player,
            candidate_count,
            kind,
            ..
        } = runner.state().waiting_for
        else {
            panic!(
                "{context}: expected ReplacementChoice for Authority + Archelos, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0, "{context}: affected token controller orders");
        assert_eq!(
            candidate_count, 2,
            "{context}: Authority and Archelos compete"
        );
        assert_eq!(kind, ReplacementChoiceKind::Order, "{context}");
        let pending = runner
            .state()
            .pending_replacement
            .as_ref()
            .expect("parked replacement exists");
        assert!(
            matches!(
                &pending.proposed,
                ProposedEvent::CreateToken {
                    copy: Some(_),
                    appended,
                    ..
                } if appended.is_empty()
            ),
            "{context}: expected single-batch copy CreateToken, got {:?}",
            pending.proposed
        );

        // Rewrite the serialized save into 0.152.0's shape: block on `spec`,
        // absent on `copy`, and `copy` carrying Mystic Reflection's controller
        // (P1) and floating-shield replacement source (ObjectId(0)).
        let mut saved = if use_trusted_envelope {
            serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
                .expect("trusted save serializes")
        } else {
            serde_json::to_value(runner.state()).expect("raw save serializes")
        };
        let create_token = if use_trusted_envelope {
            &mut saved["state"]["pending_replacement"]["proposed"]["CreateToken"]
        } else {
            &mut saved["pending_replacement"]["proposed"]["CreateToken"]
        };
        rewrite_batch_copy_to_0_152_mystic_reflection_shape(create_token, P1, ObjectId(0), context);

        let restored: PersistedGameState =
            serde_json::from_value(saved).expect("0.152.0 save decodes");
        let mut runner = GameRunner::from_state(
            restored
                .into_game_state()
                .expect("0.152.0 save passes checked restore"),
        );

        let answer = runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("answer the tapped/untapped replacement ordering");
        let mut created_sources = Vec::new();
        for event in &answer.events {
            if let GameEvent::TokenCreated {
                object_id,
                source_id,
                ..
            } = event
            {
                created_sources.push((*object_id, *source_id));
            }
        }
        // Settle Authority of the Consuls's ETB life-gain trigger and return to P0 priority.
        for _ in 0..32 {
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority to resolve Authority trigger");
                }
                other => panic!("{context}: unexpected prompt after ordering answer: {other:?}"),
            }
        }

        let copy = only_token_name(&runner, P0, "Faithful Watchdog", context);
        assert_eq!(
            created_sources,
            vec![(copy, mirror)],
            "{context}: restored copy attributes TokenCreated to Mirror Match, not Mystic Reflection"
        );
        assert_eq!(
            blockers_of(&runner, attacker),
            vec![copy],
            "{context}: restored Mystic Reflection copy still blocks the attacker"
        );
        assert_eq!(
            blocking_attackers_of(&runner, copy),
            vec![attacker],
            "{context}: blocker records the right attacker"
        );
        assert_attacker_blocked(&runner, attacker, context);
        assert_whole_batch_is_exiled_at_end_of_combat(&mut runner, &[copy], context);
    }
}

/// CR 509.4 + CR 614.6 + CR 616.1c: sibling open-choice case (`ControllerChooses`)
/// on a restored 0.152.0 save with Queen Allenal, two attackers, Mystic Reflection,
/// Authority of the Consuls, and Archelos. In 0.152.0, every rewritten `copy`
/// lacked blocking intent and carried Mystic Reflection's controller (P1) and
/// floating-shield source (`ObjectId(0)`). Restoring that save (trusted envelope
/// or raw legacy JSON) and answering the tapped/untapped ordering still prompts
/// P0 to choose which attacker the added Faithful Watchdog blocks and attributes
/// each created token to its creating source.
#[test]
fn mirror_match_restored_0_152_mystic_reflection_open_blocking_choice_still_prompts() {
    let db = shared_card_db().expect("integration card fixture must load");

    for use_trusted_envelope in [true, false] {
        let context = if use_trusted_envelope {
            "0.152.0 trusted save with Queen Allenal open blocking choice after Mystic Reflection"
        } else {
            "0.152.0 raw save with Queen Allenal open blocking choice after Mystic Reflection"
        };

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let first = scenario.add_real_card(P1, ATTACKER_NAME, Zone::Battlefield, db);
        let second = scenario.add_real_card(P1, SECOND_ATTACKER_NAME, Zone::Battlefield, db);
        let chosen = scenario.add_real_card(P1, "Faithful Watchdog", Zone::Battlefield, db);
        let queen_allenal = scenario.add_real_card(P0, QUEEN_ALLENAL, Zone::Battlefield, db);
        scenario.add_real_card(P1, "Authority of the Consuls", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Archelos, Lagoon Mystic", Zone::Battlefield, db);
        let mystic = scenario.add_real_card(P1, MYSTIC_REFLECTION, Zone::Hand, db);
        scenario.with_mana_pool(
            P1,
            (0..6)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
        let islands: Vec<ObjectId> = (0..6)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
            .collect();

        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P1;
            state.priority_player = P1;
            state.waiting_for = WaitingFor::Priority { player: P1 };
        }
        runner.cast(mystic).target_object(chosen).resolve();
        reach_caster_priority_in_declare_blockers(
            &mut runner,
            &[
                (first, AttackTarget::Player(P0)),
                (second, AttackTarget::Player(P0)),
            ],
        );
        activate_islands_and_cast_mirror_match(&mut runner, mirror, &islands);

        let WaitingFor::ReplacementChoice {
            player,
            candidate_count,
            ..
        } = runner.state().waiting_for
        else {
            panic!(
                "{context}: expected ReplacementChoice for Authority + Archelos, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0, "{context}");
        assert_eq!(candidate_count, 2, "{context}");

        let mut saved = if use_trusted_envelope {
            serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
                .expect("trusted save serializes")
        } else {
            serde_json::to_value(runner.state()).expect("raw save serializes")
        };
        let create_token = if use_trusted_envelope {
            &mut saved["state"]["pending_replacement"]["proposed"]["CreateToken"]
        } else {
            &mut saved["pending_replacement"]["proposed"]["CreateToken"]
        };
        rewrite_batch_copy_to_0_152_mystic_reflection_shape(create_token, P1, ObjectId(0), context);
        let appended = create_token["appended"]
            .as_array_mut()
            .expect("appended batches array");
        assert_eq!(
            appended.len(),
            2,
            "{context}: reach guard: second attacker batch plus Queen Allenal's added batch"
        );
        let mut saw_second_pin = false;
        let mut saw_open_choice = false;
        for batch in appended {
            if batch["spec"]["blocking_attacker"].is_number() {
                saw_second_pin = true;
            } else if batch["spec"]
                .get("blocking_choice")
                .and_then(|v| v.as_str())
                == Some("ControllerChooses")
            {
                saw_open_choice = true;
            }
            rewrite_batch_copy_to_0_152_mystic_reflection_shape(batch, P1, ObjectId(0), context);
        }
        assert!(
            saw_second_pin && saw_open_choice,
            "{context}: reach guard: found both the second attacker pin and Queen Allenal's ControllerChooses batch"
        );

        let restored: PersistedGameState =
            serde_json::from_value(saved).expect("0.152.0 save decodes");
        let mut runner = GameRunner::from_state(
            restored
                .into_game_state()
                .expect("0.152.0 save passes checked restore"),
        );

        // Answer Authority + Archelos ordering prompts and P0's open
        // blocking-attacker choice for the added token.
        let mut chose_blocker: Option<ObjectId> = None;
        let mut created_sources: Vec<(ObjectId, ObjectId)> = Vec::new();
        for _ in 0..32 {
            match runner.state().waiting_for.clone() {
                WaitingFor::ReplacementChoice { player, .. } => {
                    assert_eq!(player, P0, "{context}");
                    let res = runner
                        .act(GameAction::ChooseReplacement { index: 0 })
                        .expect("answer tapped/untapped ordering");
                    for event in &res.events {
                        if let GameEvent::TokenCreated {
                            object_id,
                            source_id,
                            ..
                        } = event
                        {
                            created_sources.push((*object_id, *source_id));
                        }
                    }
                }
                WaitingFor::EntryBlockingAttackerChoice { .. } => {
                    let (added, valid_attackers) =
                        expect_blocking_attacker_choice(&runner, context);
                    assert_sorted_sets_equal(&valid_attackers, &[first, second], context);
                    let res = runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(second)),
                        })
                        .expect("answer open blocking attacker choice");
                    for event in &res.events {
                        if let GameEvent::TokenCreated {
                            object_id,
                            source_id,
                            ..
                        } = event
                        {
                            created_sources.push((*object_id, *source_id));
                        }
                    }
                    chose_blocker = Some(added);
                }
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("resolve triggers");
                }
                other => panic!("{context}: unexpected prompt {other:?}"),
            }
        }

        let added = chose_blocker.expect("restored ControllerChooses batch still prompts P0");
        let tokens = token_ids_with_name(&runner, P0, "Faithful Watchdog");
        assert_eq!(
            tokens.len(),
            3,
            "{context}: all three entrants are Faithful Watchdogs"
        );
        let added_source = created_sources
            .iter()
            .find_map(|(id, src)| (*id == added).then_some(*src));
        assert_eq!(
            added_source,
            Some(queen_allenal),
            "{context}: added token attributes TokenCreated to Queen Allenal"
        );
        for &tok in &tokens {
            if tok != added {
                let src = created_sources
                    .iter()
                    .find_map(|(id, src)| (*id == tok).then_some(*src));
                assert_eq!(
                    src,
                    Some(mirror),
                    "{context}: Mirror Match copy attributes TokenCreated to Mirror Match"
                );
            }
        }
        assert_eq!(blocking_attackers_of(&runner, added), vec![second]);
        assert_eq!(blockers_of(&runner, first).len(), 1, "{context}");
        assert_eq!(blockers_of(&runner, second).len(), 2, "{context}");
        assert_whole_batch_is_exiled_at_end_of_combat(&mut runner, &tokens, context);
    }
}
