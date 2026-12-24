//! Calamity, Galloping Inferno: "Whenever Calamity attacks while saddled, choose a
//! nonlegendary creature that saddled it this turn and create a tapped and attacking
//! token that's a copy of it. Sacrifice that token at the beginning of the next end
//! step. Repeat this process once."
//!
//! The choice is among the creatures that saddled it (CR 702.171c), untargeted (CR
//! 115.10a), and announced while each repetition resolves (CR 608.2c + CR 608.2d).
//! Ruling (2024-04-12): "You don't have to choose the same creature both times for
//! Calamity's triggered ability."
//!
//! A creature saddles Calamity as it is tapped to pay the saddle cost (CR 702.171c),
//! so a countered activation still names its payers. Each token is put onto the
//! battlefield attacking, and with two defending players its controller chooses
//! whom it attacks before the next repetition (CR 508.4).

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const CALAMITY: &str = "Haste\nWhenever Calamity attacks while saddled, choose a nonlegendary creature that saddled it this turn and create a tapped and attacking token that's a copy of it. Sacrifice that token at the beginning of the next end step. Repeat this process once.\nSaddle 1";

struct Board {
    r: GameRunner,
    calamity: ObjectId,
    bear: ObjectId,
    elf: ObjectId,
    wolf: ObjectId,
    legend: ObjectId,
}

fn add_calamity(s: &mut GameScenario, oracle: &str) -> ObjectId {
    s.add_creature(P0, "Calamity, Galloping Inferno", 4, 6)
        .as_legendary()
        .with_subtypes(vec!["Horse", "Mount"])
        .from_oracle_text(oracle)
        .id()
}

fn board(oracle: &str) -> Board {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let calamity = add_calamity(&mut s, oracle);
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

/// CR 702.171a: announce `mount`'s saddle ability, tapping `riders` to pay.
fn announce_saddle(r: &mut GameRunner, mount: ObjectId, riders: &[ObjectId]) {
    for creature_ids in [vec![], riders.to_vec()] {
        r.act(GameAction::SaddleMount {
            mount_id: mount,
            creature_ids,
        })
        .expect("saddle");
    }
}

/// Announce the saddle ability and let it resolve.
fn saddle_mount(r: &mut GameRunner, mount: ObjectId, riders: &[ObjectId]) {
    announce_saddle(r, mount, riders);
    r.advance_until_stack_empty();
    assert!(r.state().objects[&mount].is_saddled);
}

fn saddle(b: &mut Board, riders: &[ObjectId]) {
    saddle_mount(&mut b.r, b.calamity, riders);
}

#[derive(Debug, PartialEq)]
enum Prompt {
    /// A resolution-time choice: who chooses, and the options.
    Choose(PlayerId, Vec<ObjectId>),
    /// A target chosen as the trigger is put on the stack.
    Target(PlayerId, Vec<TargetRef>),
    /// CR 508.4: whom a token put onto the battlefield attacking attacks.
    Defender(PlayerId, Vec<AttackTarget>),
}

/// The answers for the turn, consumed in order.
#[derive(Default)]
struct Picks {
    saddlers: Vec<ObjectId>,
    defenders: Vec<AttackTarget>,
}

impl Picks {
    fn saddlers(saddlers: Vec<ObjectId>) -> Self {
        Picks {
            saddlers,
            defenders: vec![],
        }
    }
}

#[derive(Default)]
struct Log {
    prompts: Vec<Prompt>,
    /// Calamity's trigger was on the stack at some point.
    trigger_stacked: bool,
}

/// Drive P0's turn until `done`, attacking P1 with Calamity and answering each
/// choice with the next of `picks` (the first saddler once they run out).
fn drive(
    r: &mut GameRunner,
    calamity: ObjectId,
    picks: &mut Picks,
    log: &mut Log,
    done: fn(&GameRunner) -> bool,
) {
    for _ in 0..400 {
        if done(r) {
            return;
        }
        let action = match r.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![(calamity, AttackTarget::Player(P1))],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                let pick = if picks.saddlers.is_empty() {
                    cards[0]
                } else {
                    picks.saddlers.remove(0)
                };
                log.prompts.push(Prompt::Choose(player, cards));
                GameAction::SelectCards { cards: vec![pick] }
            }
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => {
                let legal = target_slots[selection.current_slot].legal_targets.clone();
                let target = if picks.saddlers.is_empty() {
                    legal.first().cloned()
                } else {
                    Some(TargetRef::Object(picks.saddlers.remove(0)))
                };
                log.prompts.push(Prompt::Target(player, legal));
                GameAction::ChooseTarget { target }
            }
            WaitingFor::EntryAttackTargetChoice {
                player,
                valid_targets,
                ..
            } => {
                assert!(!picks.defenders.is_empty(), "unplanned defender choice");
                log.prompts.push(Prompt::Defender(player, valid_targets));
                GameAction::ChooseEntryAttackTarget {
                    target: picks.defenders.remove(0),
                }
            }
            // The end step's delayed sacrifice triggers.
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).expect("the turn advances");
        log.trigger_stacked |= r
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == calamity);
    }
    panic!("the turn did not reach its stop point");
}

fn at_end_of_combat(r: &GameRunner) -> bool {
    r.state().phase == Phase::EndCombat
}

fn past_end_step(r: &GameRunner) -> bool {
    r.state().active_player != P0
}

/// `(name, tapped, attack target)` of each token on the battlefield, sorted.
fn tokens(r: &GameRunner) -> Vec<(String, bool, Option<AttackTarget>)> {
    let state = r.state();
    let mut out: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|obj| obj.is_token)
        .map(|obj| {
            let attacking = state.combat.as_ref().and_then(|c| {
                c.attackers
                    .iter()
                    .find(|a| a.object_id == obj.id)
                    .map(|a| a.attack_target)
            });
            (obj.name.clone(), obj.tapped, attacking)
        })
        .collect();
    out.sort();
    out
}

/// Tapped tokens attacking `defender`.
fn tokens_attacking(
    names: &[&str],
    defender: PlayerId,
) -> Vec<(String, bool, Option<AttackTarget>)> {
    names
        .iter()
        .map(|n| (n.to_string(), true, Some(AttackTarget::Player(defender))))
        .collect()
}

fn attacking_tokens(names: &[&str]) -> Vec<(String, bool, Option<AttackTarget>)> {
    tokens_attacking(names, P1)
}

/// Run the turn: tokens at end of combat, then drive past the end step and check
/// every token was sacrificed and nothing is left pending.
fn run_turn(
    r: &mut GameRunner,
    calamity: ObjectId,
    mut picks: Picks,
) -> (Log, Vec<(String, bool, Option<AttackTarget>)>) {
    let mut log = Log::default();
    drive(r, calamity, &mut picks, &mut log, at_end_of_combat);
    let at_combat_end = tokens(r);
    drive(r, calamity, &mut picks, &mut log, past_end_step);
    assert_eq!(tokens(r), vec![], "CR 603.7a: each token was sacrificed");
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    (log, at_combat_end)
}

fn run(b: &mut Board, picks: Vec<ObjectId>) -> (Log, Vec<(String, bool, Option<AttackTarget>)>) {
    run_turn(&mut b.r, b.calamity, Picks::saddlers(picks))
}

/// Pass priority until the stack is empty, returning the events.
fn pass_until_stack_empty(r: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..20 {
        if r.state().stack.is_empty() {
            return events;
        }
        events.extend(r.act(GameAction::PassPriority).expect("pass").events);
    }
    panic!("the stack did not empty");
}

fn saddled_by_creature(events: &[GameEvent], creature: ObjectId) -> bool {
    events
        .iter()
        .any(|e| matches!(e, GameEvent::Saddled { creatures, .. } if creatures.contains(&creature)))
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
            Prompt::Choose(P0, vec![bear, elf]),
            Prompt::Choose(P0, vec![bear, elf])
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
            Prompt::Choose(P0, options.clone()),
            Prompt::Choose(P0, options.clone()),
            Prompt::Choose(P0, options),
        ]
    );
    assert_eq!(at_combat_end, attacking_tokens(&["Bear", "Elf", "Wolf"]));
}

/// CR 702.171c: the Elves saddled Calamity when they were tapped for a second
/// activation, even though Stifle countered that activation.
#[test]
fn calamity_offers_the_payer_of_a_countered_saddle_activation() {
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let calamity = add_calamity(&mut s, CALAMITY);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let stifle = s.add_real_card(P0, "Stifle", Zone::Hand, db);
    s.add_basic_land(P0, ManaColor::Blue);
    let mut r = s.build();
    saddle_mount(&mut r, calamity, &[bears]);
    announce_saddle(&mut r, calamity, &[elves]);
    let entry = r.state().stack.back().expect("saddle on the stack").id;
    let mut events = r
        .cast(stifle)
        .target_object(entry)
        .commit()
        .events()
        .to_vec();
    events.extend(pass_until_stack_empty(&mut r));
    assert!(r.state().objects[&elves].tapped);
    assert!(r.state().stack.is_empty());
    assert!(r.state().objects[&calamity].is_saddled);
    assert!(
        !saddled_by_creature(&events, elves),
        "the activation was countered"
    );

    let (log, at_combat_end) = run_turn(&mut r, calamity, Picks::saddlers(vec![elves, bears]));
    assert_eq!(
        log.prompts,
        vec![
            Prompt::Choose(P0, vec![bears, elves]),
            Prompt::Choose(P0, vec![bears, elves]),
        ]
    );
    assert_eq!(
        at_combat_end,
        attacking_tokens(&["Grizzly Bears", "Llanowar Elves"])
    );
}

/// CR 400.7: the Bears that Ephemerate returns are a new object that never
/// saddled Calamity; the saddlers that stayed are still offered.
#[test]
fn calamity_never_copies_a_saddler_that_left_and_returned() {
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let calamity = add_calamity(&mut s, CALAMITY);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let giant = s.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let ephemerate = s.add_real_card(P0, "Ephemerate", Zone::Hand, db);
    s.add_basic_land(P0, ManaColor::White);
    let mut r = s.build();
    saddle_mount(&mut r, calamity, &[bears, elves, giant]);
    r.advance_to_combat();
    r.declare_attackers(&[(calamity, AttackTarget::Player(P1))])
        .expect("attack");
    assert!(r
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == calamity));
    let before = r.state().objects[&bears].incarnation;
    r.cast(ephemerate).target_object(bears).commit();

    let (log, at_combat_end) = run_turn(&mut r, calamity, Picks::saddlers(vec![elves, giant]));
    let returned = &r.state().objects[&bears];
    assert_ne!(returned.incarnation, before);
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(
        log.prompts,
        vec![
            Prompt::Choose(P0, vec![elves, giant]),
            Prompt::Choose(P0, vec![elves, giant]),
        ]
    );
    assert_eq!(
        at_combat_end,
        attacking_tokens(&["Hill Giant", "Llanowar Elves"])
    );
}

/// The printed card with two defending players: P0 makes every choice, and the
/// second repetition still asks for its saddler after the first token's CR 508.4
/// attack choice.
#[test]
fn calamity_in_three_players_chooses_saddler_and_defender_each_repetition() {
    let db = shared_card_db().expect("printed integration cards");
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let calamity = add_calamity(&mut s, CALAMITY);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let elves = s.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let mut r = s.build();
    saddle_mount(&mut r, calamity, &[bears, elves]);
    let p2 = PlayerId(2);
    let defenders = vec![AttackTarget::Player(P1), AttackTarget::Player(p2)];

    let (log, at_combat_end) = run_turn(
        &mut r,
        calamity,
        Picks {
            saddlers: vec![elves, bears],
            defenders: vec![AttackTarget::Player(p2), AttackTarget::Player(P1)],
        },
    );
    assert_eq!(
        log.prompts,
        vec![
            Prompt::Choose(P0, vec![bears, elves]),
            Prompt::Defender(P0, defenders.clone()),
            Prompt::Choose(P0, vec![bears, elves]),
            Prompt::Defender(P0, defenders),
        ]
    );
    let mut expected = tokens_attacking(&["Grizzly Bears"], P1);
    expected.extend(tokens_attacking(&["Llanowar Elves"], p2));
    assert_eq!(at_combat_end, expected);
}
