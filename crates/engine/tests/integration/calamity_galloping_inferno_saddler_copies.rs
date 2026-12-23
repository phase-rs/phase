//! Calamity, Galloping Inferno: "Whenever Calamity attacks while saddled, choose a
//! nonlegendary creature that saddled it this turn and create a tapped and attacking
//! token that's a copy of it. Sacrifice that token at the beginning of the next end
//! step. Repeat this process once."
//!
//! The choice is among the creatures that saddled it (CR 702.171c), untargeted (CR
//! 115.10a), and announced while each repetition resolves (CR 608.2c + CR 608.2d).
//! Ruling (2024-04-12): "You don't have to choose the same creature both times for
//! Calamity's triggered ability."

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

const CALAMITY: &str = "Haste\nWhenever Calamity attacks while saddled, choose a nonlegendary creature that saddled it this turn and create a tapped and attacking token that's a copy of it. Sacrifice that token at the beginning of the next end step. Repeat this process once.\nSaddle 1";

struct Board {
    r: GameRunner,
    calamity: ObjectId,
    bear: ObjectId,
    elf: ObjectId,
    wolf: ObjectId,
    legend: ObjectId,
}

fn board(oracle: &str) -> Board {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let calamity = s
        .add_creature(P0, "Calamity, Galloping Inferno", 4, 6)
        .as_legendary()
        .with_subtypes(vec!["Horse", "Mount"])
        .from_oracle_text(oracle)
        .id();
    let bear = s.add_creature(P0, "Bear", 2, 2).id();
    let elf = s.add_creature(P0, "Elf", 1, 1).id();
    let wolf = s.add_creature(P0, "Wolf", 2, 2).id();
    let legend = s.add_creature(P0, "Legend", 1, 1).as_legendary().id();
    s.add_creature(P0, "Bystander", 1, 1);
    Board {
        r: s.build(),
        calamity,
        bear,
        elf,
        wolf,
        legend,
    }
}

/// CR 702.171a: announce Calamity's saddle ability, tapping `riders` to pay, and
/// let it resolve.
fn saddle(b: &mut Board, riders: &[ObjectId]) {
    for creature_ids in [vec![], riders.to_vec()] {
        b.r.act(GameAction::SaddleMount {
            mount_id: b.calamity,
            creature_ids,
        })
        .expect("saddle");
    }
    b.r.advance_until_stack_empty();
    assert!(b.r.state().objects[&b.calamity].is_saddled);
}

#[derive(Debug, PartialEq)]
enum Prompt {
    /// A resolution-time choice, with its options.
    Choose(Vec<ObjectId>),
    /// A target chosen as the trigger is put on the stack.
    Target(Vec<TargetRef>),
}

#[derive(Default)]
struct Log {
    prompts: Vec<Prompt>,
    /// Calamity's trigger was on the stack at some point.
    trigger_stacked: bool,
}

/// Drive P0's turn until `done`, attacking with Calamity and answering each choice
/// with the next of `picks` (the first option once they run out).
fn drive(b: &mut Board, picks: &mut Vec<ObjectId>, log: &mut Log, done: fn(&GameRunner) -> bool) {
    for _ in 0..400 {
        if done(&b.r) {
            return;
        }
        let action = match b.r.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![(b.calamity, AttackTarget::Player(P1))],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                let pick = if picks.is_empty() {
                    cards[0]
                } else {
                    picks.remove(0)
                };
                log.prompts.push(Prompt::Choose(cards));
                GameAction::SelectCards { cards: vec![pick] }
            }
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let legal = target_slots[selection.current_slot].legal_targets.clone();
                let target = if picks.is_empty() {
                    legal.first().cloned()
                } else {
                    Some(TargetRef::Object(picks.remove(0)))
                };
                log.prompts.push(Prompt::Target(legal));
                GameAction::ChooseTarget { target }
            }
            // The end step's delayed sacrifice triggers.
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        b.r.act(action).expect("the turn advances");
        log.trigger_stacked |=
            b.r.state()
                .stack
                .iter()
                .any(|entry| entry.source_id == b.calamity);
    }
    panic!("the turn did not reach its stop point");
}

fn at_end_of_combat(r: &GameRunner) -> bool {
    r.state().phase == Phase::EndCombat
}

fn past_end_step(r: &GameRunner) -> bool {
    r.state().active_player != P0
}

/// `(name, tapped, attacking)` of each token on the battlefield, sorted.
fn tokens(r: &GameRunner) -> Vec<(String, bool, bool)> {
    let state = r.state();
    let mut out: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|obj| obj.is_token)
        .map(|obj| {
            let attacking = state
                .combat
                .as_ref()
                .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == obj.id));
            (obj.name.clone(), obj.tapped, attacking)
        })
        .collect();
    out.sort();
    out
}

fn attacking_tokens(names: &[&str]) -> Vec<(String, bool, bool)> {
    names.iter().map(|n| (n.to_string(), true, true)).collect()
}

/// Run the turn: tokens at end of combat, then drive past the end step and check
/// every token was sacrificed and nothing is left pending.
fn run(b: &mut Board, mut picks: Vec<ObjectId>) -> (Log, Vec<(String, bool, bool)>) {
    let mut log = Log::default();
    drive(b, &mut picks, &mut log, at_end_of_combat);
    let at_combat_end = tokens(&b.r);
    drive(b, &mut picks, &mut log, past_end_step);
    assert_eq!(tokens(&b.r), vec![], "CR 603.7a: each token was sacrificed");
    assert!(b.r.state().stack.is_empty());
    assert!(matches!(
        b.r.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    (log, at_combat_end)
}

/// Each repetition copies the saddler chosen in it; the second choice need not
/// repeat the first.
#[test]
fn calamity_copies_a_different_saddler_each_repetition() {
    let mut b = board(CALAMITY);
    let (bear, elf) = (b.bear, b.elf);
    saddle(&mut b, &[bear, elf]);
    let (log, at_combat_end) = run(&mut b, vec![bear, elf]);
    assert_eq!(
        log.prompts,
        vec![
            Prompt::Choose(vec![bear, elf]),
            Prompt::Choose(vec![bear, elf])
        ]
    );
    assert_eq!(at_combat_end, attacking_tokens(&["Bear", "Elf"]));
}

/// "Nonlegendary" bounds the class: the one eligible saddler is copied in each
/// repetition without a prompt.
#[test]
fn calamity_never_copies_a_legendary_saddler() {
    let mut b = board(CALAMITY);
    let (bear, legend) = (b.bear, b.legend);
    saddle(&mut b, &[legend, bear]);
    let (log, at_combat_end) = run(&mut b, vec![]);
    assert_eq!(log.prompts, vec![]);
    assert_eq!(at_combat_end, attacking_tokens(&["Bear", "Bear"]));
}

/// With no eligible saddler, neither repetition creates anything or waits on a
/// choice.
#[test]
fn calamity_with_only_a_legendary_saddler_creates_nothing() {
    let mut b = board(CALAMITY);
    let legend = b.legend;
    saddle(&mut b, &[legend]);
    let (log, at_combat_end) = run(&mut b, vec![]);
    assert!(log.trigger_stacked, "reach: Calamity's attack trigger");
    assert_eq!(log.prompts, vec![]);
    assert_eq!(at_combat_end, vec![]);
}

/// Constructed text: "Repeat this process twice." in place of "once." No printed
/// card holds a resolution-time choice made before its counted loop across three
/// repetitions; the nearest, Another Round ("… Then repeat this process X more
/// times."), makes its choice inside each repetition. The third repetition resumes
/// from a parked loop and still makes its own choice.
#[test]
fn calamity_text_repeated_twice_chooses_each_time() {
    let text = CALAMITY.replace("Repeat this process once.", "Repeat this process twice.");
    let mut b = board(&text);
    let (bear, elf, wolf) = (b.bear, b.elf, b.wolf);
    saddle(&mut b, &[bear, elf, wolf]);
    let (log, at_combat_end) = run(&mut b, vec![bear, elf, wolf]);
    let options = vec![bear, elf, wolf];
    assert_eq!(
        log.prompts,
        vec![
            Prompt::Choose(options.clone()),
            Prompt::Choose(options.clone()),
            Prompt::Choose(options),
        ]
    );
    assert_eq!(at_combat_end, attacking_tokens(&["Bear", "Elf", "Wolf"]));
}
