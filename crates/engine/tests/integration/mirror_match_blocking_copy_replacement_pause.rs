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
//!
//! CR 509.4, 509.4a, 506.3a, 506.3e, 614.1a, 614.6, 616.1e, 616.1f, 603.7a,
//! 603.7c, 608.2c and 510.1c verified against docs/MagicCompRules.txt.
//!
//! Scope matrix covered here: the ordinary replacement-free resolution for one
//! and two attackers, replacement declined, accepted Cat, accepted Dog (3/1
//! vigilance), an earlier token effect's ledger, two attackers under one pause,
//! an attacker removed from combat during the pause, an attacker attacking a
//! planeswalker controlled by the caster, two attackers with Chatterfang,
//! Parallel Lives, or Queen Allenal, Chatterfang plus Jinnie Fay ordering,
//! Halving Season with Chatterfang, Jinnie Fay applied before Chatterfang, an
//! animated-land attacker whose copy enters noncreature, and a non-Mirror
//! Second Harvest pin.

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
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const CHATTERFANG: &str = "Chatterfang, Squirrel General";
const JINNIE_FAY: &str = "Jinnie Fay, Jetmir's Second";
const MIRROR_MATCH: &str = "Mirror Match";
const QUEEN_ALLENAL: &str = "Queen Allenal of Ruadach";
const HALVING_SEASON: &str = "Halving Season";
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
        object.name, name,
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

/// CR 614.1a + CR 614.6 + CR 616.1f: Queen Allenal of Ruadach appends one
/// Soldier to the single Mirror Match creation event (a fixed count, so the
/// whole total sits on the first admitted batch). The Soldier blocks the same
/// attacker as that batch's copy, and exactly one Soldier exists in total.
///
/// EXPECTED DIFFERENCE FROM MAIN: on main each attacker had its own creation
/// event, so Queen Allenal added one Soldier per attacker and main created two
/// Soldiers. One creation event makes exactly one Soldier.
#[test]
fn mirror_match_two_attackers_with_queen_allenal_adds_one_soldier_on_the_first_batch() {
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
    assert_mirror_match_finished_without_parked_state(
        &runner,
        mirror,
        "two attackers with Queen Allenal",
    );

    let tokens = has_token_controlled_by(&runner, P0);
    assert_eq!(
        tokens.len(),
        3,
        "two copy tokens plus one appended Soldier, got {tokens:?}"
    );
    let soldiers = token_ids_with_subtype(&runner, P0, "Soldier");
    assert_eq!(
        soldiers.len(),
        1,
        "reach guard: Queen Allenal appends exactly one Soldier token in total"
    );
    let soldier = soldiers[0];
    let soldier_object = &runner.state().objects[&soldier];
    assert!(soldier_object.is_token);
    assert_eq!(soldier_object.controller, P0);
    assert_eq!(soldier_object.power(Reader::Outside), Some(1));
    assert_eq!(soldier_object.toughness(Reader::Outside), Some(1));
    assert!(
        soldier_object.color.contains(&ManaColor::White),
        "the appended Soldier is white, got {:?}",
        soldier_object.color
    );
    assert!(
        soldier_object
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "the appended Soldier is a creature token"
    );

    let mut copies = token_ids_with_name(&runner, P0, ATTACKER_NAME);
    copies.extend(token_ids_with_name(&runner, P0, SECOND_ATTACKER_NAME));
    assert_eq!(
        copies.len(),
        2,
        "one copy token per attacker, got {copies:?}"
    );
    let ledger = runner.state().last_created_token_ids.clone();
    assert_eq!(
        ledger.len(),
        3,
        "the compound event published its two copies and the Soldier"
    );
    // The ledger publishes the event's tokens in batch order, so the first
    // copy token in it belongs to the first admitted batch.
    let first_copy = ledger
        .iter()
        .copied()
        .find(|id| copies.contains(id))
        .expect("the ledger holds both copy tokens");

    let first_attacker = blocking_attackers_of(&runner, first_copy);
    assert_eq!(
        first_attacker.len(),
        1,
        "the first batch's copy blocks its own attacker"
    );
    let first_attacker = first_attacker[0];
    assert_eq!(
        runner.state().objects[&first_attacker].name,
        runner.state().objects[&first_copy].name,
        "the first copy blocks the attacker it copies"
    );
    for (attacker, name) in [
        (attacker_a, ATTACKER_NAME),
        (attacker_b, SECOND_ATTACKER_NAME),
    ] {
        let copy = token_ids_with_name(&runner, P0, name)[0];
        assert_eq!(
            blocking_attackers_of(&runner, copy),
            vec![attacker],
            "the {name} copy blocks its own attacker"
        );
        assert_attacker_blocked(&runner, attacker, name);
    }
    // No printed rule or ruling decides which attacker the one Soldier blocks:
    // Queen Allenal's ruling says "Anything else specified in the effect
    // creating the tokens (such as tapped, attacking, ...) applies to both the
    // original tokens and the Soldier", but Mirror Match's "blocking that
    // creature" names a different creature per batch; placing the Soldier on
    // the first admitted batch's attacker is implementation order.
    assert_eq!(
        blocking_attackers_of(&runner, soldier),
        vec![first_attacker],
        "the one Soldier sits on the first admitted batch and blocks the same attacker as that batch's copy"
    );
    let other_attacker = if first_attacker == attacker_a {
        attacker_b
    } else {
        attacker_a
    };
    let other_copy = copies
        .iter()
        .copied()
        .find(|copy| *copy != first_copy)
        .expect("the second copy exists");
    assert_eq!(
        blockers_of(&runner, other_attacker),
        vec![other_copy],
        "the second batch's copy is the only blocker of its attacker"
    );

    let exiled = advance_to_postcombat_main_collecting_exile(&mut runner);
    assert_sorted_sets_equal(
        &exiled,
        &tokens,
        "Mirror Match's delayed trigger exiles both copies and the Soldier",
    );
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
