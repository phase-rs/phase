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
//!
//! `docs/MagicCompRules.txt` is absent in this checkout, so only the three CR
//! numbers supplied with the task are cited here.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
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
const ATTACKER_NAME: &str = "Wall of Frost";

#[derive(Clone, Copy, Debug)]
enum Answer {
    Decline,
    AcceptCat,
}

/// Declare `attacker` attacking P0, declare no blockers, and pass priority
/// until P0 (the defending player) has priority in the declare blockers step.
fn reach_caster_priority_in_declare_blockers(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .expect("P1's attacker is declared attacking P0");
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
            WaitingFor::Priority { player } if declared_blockers && player == P0 => return,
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

#[test]
fn mirror_match_copy_enters_blocking_and_is_exiled_after_jinnie_fay_pause() {
    for answer in [Answer::Decline, Answer::AcceptCat] {
        let db = shared_card_db().expect("integration card fixture must load");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // P1 attacks P0 with a 0-power creature so combat damage leaves both the
        // original and the blocking token alive until the end-of-combat exile.
        let attacker = scenario.add_creature(P1, ATTACKER_NAME, 0, 7).id();
        let jinnie = scenario.add_real_card(P0, JINNIE_FAY, Zone::Battlefield, db);
        let mirror = scenario.add_real_card(P0, MIRROR_MATCH, Zone::Hand, db);
        let islands: Vec<ObjectId> = (0..6)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
            .collect();

        let mut runner = scenario.build();
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

        reach_caster_priority_in_declare_blockers(&mut runner, attacker);
        for island in &islands {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: *island,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("activate Island for blue mana");
        }

        // Cast Mirror Match through the production cast pipeline and resolve
        // to the Jinnie Fay optional replacement prompt.
        let _outcome = runner.cast(mirror).resolve();
        let (accept_index, decline_index) = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player,
                candidates,
                kind,
                ..
            } => {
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
                    .unwrap_or_else(|| {
                        panic!("Jinnie Fay's accept candidate missing: {candidates:?}")
                    });
                let decline = candidates
                    .iter()
                    .position(|candidate| candidate.description == "Decline")
                    .unwrap_or_else(|| panic!("Decline candidate missing: {candidates:?}"));
                (accept, decline)
            }
            other => panic!(
                "expected Jinnie Fay's optional replacement prompt while Mirror Match resolves, got {other:?}"
            ),
        };

        let index = match answer {
            Answer::Decline => decline_index,
            Answer::AcceptCat => accept_index,
        };
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer Jinnie Fay's replacement");
        if matches!(answer, Answer::AcceptCat) {
            match runner.state().waiting_for.clone() {
                WaitingFor::ChooseOneOfBranch { player, .. } => {
                    assert_eq!(player, P0, "P0 chooses the substitute");
                }
                other => panic!("accepting Jinnie Fay must ask Cat or Dog, got {other:?}"),
            }
            runner
                .act(GameAction::ChooseBranch { index: 0 })
                .expect("choose the Cat branch");
        }

        // Finish resolving Mirror Match; nothing else is on the stack.
        for _ in 0..64 {
            if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                && runner.state().stack.is_empty()
                && runner.state().resolution_stack.is_empty()
            {
                break;
            }
            match runner.state().waiting_for.clone() {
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
        assert_eq!(
            runner.state().objects[&mirror].zone,
            Zone::Graveyard,
            "Mirror Match must finish resolving"
        );
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().resolution_stack.is_empty());

        let tokens = has_token_controlled_by(&runner, P0);
        let [copy] = tokens.as_slice() else {
            panic!("exactly one token must be created, got {tokens:?}");
        };
        let copy = *copy;
        let copy_object = &runner.state().objects[&copy];
        assert!(copy_object.is_token);
        assert_eq!(copy_object.controller, P0);
        match answer {
            Answer::Decline => {
                assert_eq!(
                    copy_object.name, ATTACKER_NAME,
                    "declining keeps the copy of the attacking creature"
                );
                assert_eq!(copy_object.power(Reader::Outside), Some(0));
                assert_eq!(copy_object.toughness(Reader::Outside), Some(7));
            }
            Answer::AcceptCat => {
                assert_eq!(
                    copy_object.name, "Cat",
                    "accepting Jinnie Fay creates the Cat substitute"
                );
                assert!(
                    copy_object
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == "Cat"),
                    "the token must have the Cat subtype, got {:?}",
                    copy_object.card_types.subtypes
                );
                assert_eq!(copy_object.power(Reader::Outside), Some(2));
                assert_eq!(copy_object.toughness(Reader::Outside), Some(2));
                assert!(
                    copy_object.keywords.contains(&Keyword::Haste),
                    "the Cat has haste, got {:?}",
                    copy_object.keywords
                );
                assert!(
                    copy_object
                        .card_types
                        .core_types
                        .contains(&CoreType::Creature),
                    "the Cat is a creature"
                );
            }
        }

        // CR 509.4 + CR 614.1a + CR 614.6: the copy enters blocking the
        // attacker it was created against, whether Jinnie Fay was declined or
        // replaced the copy with a Cat (its ruling keeps entry state specified
        // by the creating effect).
        let combat = runner
            .state()
            .combat
            .as_ref()
            .expect("combat must still be active");
        assert_eq!(
            combat.blocker_to_attacker.get(&copy).map(Vec::as_slice),
            Some(&[attacker][..]),
            "{answer:?}: the copy enters blocking its attacker"
        );
        assert_eq!(
            combat.blocker_assignments.get(&attacker).map(Vec::as_slice),
            Some(&[copy][..]),
            "{answer:?}: the attacker's blocker list names the entering copy"
        );
        let attacker_info = combat
            .attackers
            .iter()
            .find(|info| info.object_id == attacker)
            .expect("attacker is still in combat");
        assert!(
            attacker_info.blocked,
            "{answer:?}: the attacker is blocked by the entering copy"
        );

        // CR 614.1a + CR 614.6 + Mirror Match's text: "Exile those tokens at
        // end of combat" exiles the created copy/Cat even after the pause.
        let mut combat_events = Vec::new();
        for _ in 0..128 {
            if runner.state().phase == Phase::PostCombatMain {
                break;
            }
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    combat_events.extend(
                        runner
                            .act(GameAction::PassPriority)
                            .expect("pass priority toward end of combat")
                            .events,
                    );
                }
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let order = (0..triggers.len()).collect();
                    combat_events.extend(
                        runner
                            .act(GameAction::OrderTriggers { order })
                            .expect("order end-of-combat triggers")
                            .events,
                    );
                }
                other => panic!("unexpected prompt on the way to end of combat: {other:?}"),
            }
        }
        assert_eq!(
            runner.state().phase,
            Phase::PostCombatMain,
            "{answer:?}: combat must reach the postcombat main phase"
        );
        assert!(
            combat_events.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Exile,
                    ..
                } if *object_id == copy
            )),
            "{answer:?}: Mirror Match's end-of-combat delayed trigger must exile its token"
        );
    }
}
