//! Firkraag, Cunning Instigator.
//!
//! The attack trigger: "Whenever one or more Dragons you control attack an
//! opponent, goad target creature that player controls." Kaalia of the Vast is the
//! other printed card with an "attacks an opponent" trigger head.
//!
//! CR references:
//!   - CR 508.3a: an attack on a player is not an attack on a planeswalker or
//!     battle.
//!   - CR 603.2c: each attacked opponent is its own occurrence.
//!   - CR 508.5a + CR 508.7a: "that player" is the one player declared as attacked.
//!   - CR 701.15a: goad.
//!
//! The damage trigger: "Whenever a creature deals combat damage to one of your
//! opponents, if that creature had to attack this combat, you put a +1/+1 counter on
//! Firkraag and you draw a card."
//!   - CR 506.7: "had to attack" is answered when attackers are declared.
//!   - CR 508.4c: a creature put onto the battlefield attacking was not declared.
//!   - CR 603.4: the condition is checked again on resolution.
//!   - A save from a release that did not record the answer is refused when Firkraag's
//!     ability could need it.

use std::collections::HashSet;

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    with_recovered_payment_board, CombatTaxPending, GameState, PersistedGameState,
    PersistedRestoreError, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const FIRKRAAG: &str = "Flying, haste\nWhenever one or more Dragons you control attack an opponent, goad target creature that player controls.\nWhenever a creature deals combat damage to one of your opponents, if that creature had to attack this combat, you put a +1/+1 counter on Firkraag and you draw a card.";
const KAALIA: &str = "Flying\nWhenever Kaalia attacks an opponent, you may put an Angel, Demon, or Dragon creature card from your hand onto the battlefield tapped and attacking that opponent.";
const SHIVAN_DRAGON: &str = "Flying\n{R}: This creature gets +1/+0 until end of turn.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";
const JUGGERNAUT: &str =
    "This creature attacks each combat if able.\nThis creature can't be blocked by Walls.";
const DISRUPT_DECORUM: &str = "Goad all creatures you don't control. (Until your next turn, those creatures attack each combat if able and attack a player other than you if able.)";
const ALLURING_SIREN: &str =
    "{T}: Target creature an opponent controls attacks you this turn if able.";
const FORM_OF_THE_DRAGON: &str = "At the beginning of your upkeep, this enchantment deals 5 damage to any target.\nAt the beginning of each end step, your life total becomes 5.\nCreatures without flying can't attack you.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const GOBLIN_ASSAULT: &str = "At the beginning of your upkeep, create a 1/1 red Goblin creature token with haste.\nGoblin creatures attack each combat if able.";
const RAGING_GOBLIN: &str =
    "Haste (This creature can attack and {T} as soon as it comes under your control.)";
const DEMYSTIFY: &str = "Destroy target enchantment.";
const RELENTLESS_ASSAULT: &str = "Untap all creatures that attacked this turn. After this main phase, there is an additional combat phase followed by an additional main phase.";
const PREEMINENT_CAPTAIN: &str = "First strike (This creature deals combat damage before creatures without first strike.)\nWhenever this creature attacks, you may put a Soldier creature card from your hand onto the battlefield tapped and attacking.";
const BOROS_RECRUIT: &str = "({R/W} can be paid with either {R} or {W}.)\nFirst strike";
const GIDEON_JURA: &str = "[+2]: During target opponent's next turn, creatures that player controls attack Gideon Jura if able.\n[−2]: Destroy target tapped creature.\n[0]: Until end of turn, Gideon Jura becomes a 6/6 Human Soldier creature that's still a planeswalker. Prevent all damage that would be dealt to him this turn.";
const CONFISCATE: &str = "Enchant permanent\nYou control enchanted permanent.";
const IMPRISONED_IN_THE_MOON: &str = "Enchant creature, land, or planeswalker\nEnchanted permanent is a colorless land with \"{T}: Add {C}\" and loses all other card types and abilities.";
const BOOMERANG: &str = "Return target permanent to its owner's hand.";
const PROPAGANDA: &str = "Creatures can't attack you unless their controller pays {2} for each creature they control that's attacking you.";

fn add_jace(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(player, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .as_planeswalker_with_loyalty("Jace", 3)
        .id()
}

/// Three players. P0 controls Firkraag, Shivan Dragon and Grizzly Bears; P1 and P2
/// control two creatures each, so every goad trigger asks for its target; P1 also
/// controls Jace Beleren.
struct Board {
    runner: GameRunner,
    firkraag: ObjectId,
    shivan: ObjectId,
    bears: ObjectId,
    jace: ObjectId,
    p1_creatures: Vec<ObjectId>,
    p2_creatures: Vec<ObjectId>,
}

fn board() -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let firkraag = scenario
        .add_creature_from_oracle(P0, "Firkraag, Cunning Instigator", 3, 3, FIRKRAAG)
        .with_subtypes(vec!["Dragon"])
        .id();
    let shivan = scenario
        .add_creature_from_oracle(P0, "Shivan Dragon", 5, 5, SHIVAN_DRAGON)
        .with_subtypes(vec!["Dragon"])
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut two_creatures = |player| {
        vec![
            scenario.add_creature(player, "Grizzly Bears", 2, 2).id(),
            scenario.add_creature(player, "Hill Giant", 3, 3).id(),
        ]
    };
    let p1_creatures = two_creatures(P1);
    let p2_creatures = two_creatures(P2);
    let jace = add_jace(&mut scenario, P1);
    Board {
        runner: scenario.build(),
        firkraag,
        shivan,
        bears,
        jace,
        p1_creatures,
        p2_creatures,
    }
}

/// P0 declares `attacks`.
fn declare(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner.advance_to_combat();
    runner
        .declare_attackers(attacks)
        .expect("the attack is legal");
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .map(|combat| combat.attackers.len()),
        Some(attacks.len()),
        "reach guard: the attack is declared"
    );
}

/// Resolve the attack triggers. Returns the creatures each goad trigger offered as
/// its target, sorted, and takes the first legal one each time.
fn resolve_goads(runner: &mut GameRunner) -> Vec<Vec<ObjectId>> {
    let mut offered = Vec::new();
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1, "goad has one target");
                let mut creatures: Vec<ObjectId> = target_slots[0]
                    .legal_targets
                    .iter()
                    .map(|target| match target {
                        TargetRef::Object(id) => *id,
                        other => panic!("goad offered {other:?}"),
                    })
                    .collect();
                creatures.sort();
                offered.push(creatures);
                runner
                    .choose_first_legal_target()
                    .expect("choose the goad target");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                offered.sort();
                return offered;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving goad triggers: {other:?}"),
        }
    }
    panic!("the goad triggers did not resolve");
}

/// How many of `creatures` are goaded. Every goad here is P0's.
fn goaded(runner: &GameRunner, creatures: &[ObjectId]) -> usize {
    creatures
        .iter()
        .map(|id| &runner.state().objects[id].goaded_by)
        .filter(|goaders| !goaders.is_empty())
        .inspect(|goaders| assert_eq!(**goaders, HashSet::from([P0])))
        .count()
}

/// CR 603.2c: Dragons attacking two opponents make two triggers, and each goads a
/// creature of its own attacked opponent.
#[test]
fn dragons_attacking_two_opponents_goad_a_creature_of_each() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[
            (board.firkraag, AttackTarget::Player(P1)),
            (board.shivan, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        vec![board.p1_creatures.clone(), board.p2_creatures.clone()]
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 1);
    assert_eq!(goaded(&board.runner, &board.p2_creatures), 1);
}

/// CR 603.2c: "one or more Dragons" attacking one opponent are one occurrence, and
/// a non-Dragon attacking the other opponent adds none.
#[test]
fn dragons_attacking_one_opponent_trigger_once() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[
            (board.firkraag, AttackTarget::Player(P1)),
            (board.shivan, AttackTarget::Player(P1)),
            (board.bears, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        vec![board.p1_creatures.clone()]
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 1);
    assert_eq!(goaded(&board.runner, &board.p2_creatures), 0);
}

/// CR 508.3a: a planeswalker an opponent controls is not that opponent. Firkraag
/// attacks P1's Jace; only Shivan Dragon attacks a player.
#[test]
fn a_dragon_attacking_a_planeswalker_does_not_count() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[
            (board.firkraag, AttackTarget::Planeswalker(board.jace)),
            (board.shivan, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        vec![board.p2_creatures.clone()]
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 0);
    assert_eq!(goaded(&board.runner, &board.p2_creatures), 1);
}

/// CR 508.3a: no Dragon attacks a player, so nothing triggers. The row above is the
/// positive: the same Firkraag triggers once a Dragon attacks one.
#[test]
fn dragons_attacking_only_a_planeswalker_do_not_trigger() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[(board.firkraag, AttackTarget::Planeswalker(board.jace))],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        Vec::<Vec<ObjectId>>::new()
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 0);
}

/// Turn a battlefield creature into a Siege with the given protector (CR 310.9b).
/// Local copy of the helper in `attacked_player_referent.rs`.
fn make_into_siege(runner: &mut GameRunner, id: ObjectId, protector: PlayerId, defense: u32) {
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.clear();
    obj.card_types.core_types.push(CoreType::Battle);
    obj.card_types.subtypes = vec!["Siege".to_string()];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(None);
    obj.set_toughness(None);
    obj.set_copiable_base_power(None);
    obj.set_copiable_base_toughness(None);
    obj.set_defense(Some(defense));
    obj.base_defense = Some(defense);
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Defense, defense);
    obj.chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

/// Kaalia attacks what `pick` returns, given P1's Jace and a Siege P1 protects.
/// Without `pick` neither is there, and she attacks P1: then P1 is all a creature can
/// enter attacking, and where hers enters is not what this test is about. If she
/// triggers, P0 accepts. Returns the board and the Shivan Dragon that began in P0's
/// hand.
fn kaalia_attacks(pick: Option<fn(ObjectId, ObjectId) -> AttackTarget>) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaalia = scenario
        .add_creature_from_oracle(P0, "Kaalia of the Vast", 2, 2, KAALIA)
        .id();
    let shivan = scenario
        .add_creature_to_hand_from_oracle(P0, "Shivan Dragon", 5, 5, SHIVAN_DRAGON)
        .with_subtypes(vec!["Dragon"])
        .id();
    let other_defenders = pick.map(|pick| {
        let jace = add_jace(&mut scenario, P1);
        let siege = scenario.add_creature(P0, "Siege Stand-in", 0, 0).id();
        (siege, pick(jace, siege))
    });
    let mut runner = scenario.build();
    let attacked = match other_defenders {
        Some((siege, attacked)) => {
            make_into_siege(&mut runner, siege, P1, 5);
            attacked
        }
        None => AttackTarget::Player(P1),
    };
    declare(&mut runner, &[(kaalia, attacked)]);
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Kaalia's may");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return (runner, shivan);
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving Kaalia: {other:?}"),
        }
    }
    panic!("Kaalia's trigger did not resolve");
}

/// Kaalia ruling: "Kaalia's ability doesn't trigger if it attacks a planeswalker or
/// battle."
#[test]
fn kaalia_triggers_on_an_opponent_but_not_a_planeswalker_or_battle() {
    let (runner, shivan) = kaalia_attacks(None);
    assert_eq!(runner.state().objects[&shivan].zone, Zone::Battlefield);
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .is_some_and(|combat| combat.attackers.iter().any(|attacker| {
                attacker.object_id == shivan && attacker.attack_target == AttackTarget::Player(P1)
            })),
        "Shivan Dragon entered attacking P1"
    );

    let not_players: [fn(ObjectId, ObjectId) -> AttackTarget; 2] = [
        |jace, _| AttackTarget::Planeswalker(jace),
        |_, siege| AttackTarget::Battle(siege),
    ];
    for pick in not_players {
        let (runner, shivan) = kaalia_attacks(Some(pick));
        assert_eq!(runner.state().objects[&shivan].zone, Zone::Hand);
    }
}

/// P0's library at the start: Firkraag's draws are counted from it.
const LIBRARY: usize = 4;

/// `players` seats, P0's precombat main phase, Firkraag under P0's control.
fn firkraag_table(players: u8) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; LIBRARY]);
    let firkraag = scenario
        .add_creature_from_oracle(P0, "Firkraag, Cunning Instigator", 3, 3, FIRKRAAG)
        .with_subtypes(vec!["Dragon"])
        .id();
    (scenario, firkraag)
}

fn free_spell(scenario: &mut GameScenario, name: &str, is_instant: bool, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn free_aura(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand(P0, name, false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// Pass priority, declining to block and accepting "you may", until `done` holds.
fn play_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..96 {
        if done(runner.state()) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("never reached; phase {:?}", runner.state().phase);
}

/// Finish this combat and everything it triggered.
fn finish_combat(runner: &mut GameRunner) {
    play_until(runner, |state| {
        state.phase == Phase::PostCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
}

/// How many times Firkraag's damage ability has resolved: a counter and a card each.
fn payoffs(runner: &GameRunner, firkraag: ObjectId) -> usize {
    let counters = runner.state().objects[&firkraag]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0) as usize;
    assert_eq!(
        LIBRARY - runner.state().players[0].library.len(),
        counters,
        "one card for each counter"
    );
    counters
}

/// CR 506.7: the answer belongs to each creature. Juggernaut had to attack; the Bears
/// beside it did not.
#[test]
fn only_the_creature_that_had_to_attack_counts() {
    let (mut scenario, firkraag) = firkraag_table(2);
    let juggernaut = scenario
        .add_creature_from_oracle(P0, "Juggernaut", 5, 3, JUGGERNAUT)
        .as_artifact_creature()
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    declare(
        &mut runner,
        &[
            (juggernaut, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P1)),
        ],
    );
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 13);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 701.15b: goad requires the attack. "A creature" is anyone's: P1's Bears, goaded
/// by P0, damage P2.
#[test]
fn a_goaded_creature_had_to_attack() {
    let (mut scenario, firkraag) = firkraag_table(3);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let decorum = free_spell(&mut scenario, "Disrupt Decorum", false, DISRUPT_DECORUM);
    let mut runner = scenario.build();
    runner.cast(decorum).resolve();
    assert_eq!(goaded(&runner, &[bears]), 1, "reach guard: goaded");

    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    declare(&mut runner, &[(bears, AttackTarget::Player(P2))]);
    finish_combat(&mut runner);
    assert_eq!(runner.life(P2), 18);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 506.7 + CR 508.1d: Alluring Siren requires an attack on one player, which is a
/// requirement to attack. The other Bears had none.
#[test]
fn a_creature_required_to_attack_one_player_had_to_attack() {
    let (mut scenario, firkraag) = firkraag_table(2);
    let siren = scenario
        .add_creature_from_oracle(P1, "Alluring Siren", 1, 1, ALLURING_SIREN)
        .id();
    let lured = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let free = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 gets priority");
    runner.activate(siren, 0).target_object(lured).resolve();
    declare(
        &mut runner,
        &[
            (lured, AttackTarget::Player(P1)),
            (free, AttackTarget::Player(P1)),
        ],
    );
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 16);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 506.7 + CR 508.1d: Alluring Siren requires the Bears to attack P1, and Form of
/// the Dragon stops them. They attack P2 instead, and they still had to attack.
#[test]
fn a_creature_stopped_from_obeying_a_requirement_still_had_to_attack() {
    let (mut scenario, firkraag) = firkraag_table(3);
    let siren = scenario
        .add_creature_from_oracle(P1, "Alluring Siren", 1, 1, ALLURING_SIREN)
        .id();
    scenario.add_enchantment_from_oracle(P1, "Form of the Dragon", FORM_OF_THE_DRAGON);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 gets priority");
    runner.activate(siren, 0).target_object(bears).resolve();
    runner.advance_to_combat();
    let rejected = runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect_err("Form of the Dragon stops the required attack");
    assert!(
        format!("{rejected:?}").contains("can't attack Player(PlayerId(1))"),
        "{rejected:?}"
    );

    declare(&mut runner, &[(bears, AttackTarget::Player(P2))]);
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.life(P2), 18);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// P1 uses Gideon Jura's +2 on P0. On P0's next turn P0 answers Gideon with the free
/// spell `answer` adds. Returns the game after that, Firkraag, Gideon and P0's Bears.
fn gideon_answered_by(
    answer: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (mut scenario, firkraag) = firkraag_table(2);
    scenario.with_library_top(P0, &["Forest"]);
    let gideon = scenario
        .add_planeswalker_from_oracle(P1, "Gideon Jura", "Gideon", 6, GIDEON_JURA)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let answer = answer(&mut scenario);
    let mut runner = scenario.build();

    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.activate(gideon, 0).target_player(P0).resolve();
    play_until(&mut runner, |state| {
        state.active_player == P0 && state.phase == Phase::PreCombatMain
    });
    assert_eq!(
        runner.state().players[0].library.len(),
        LIBRARY,
        "P0 drew the extra card for the turn"
    );
    runner.cast(answer).target_object(gideon).resolve();
    (runner, firkraag, gideon, bears)
}

/// CR 506.7: P0 takes Gideon Jura with Confiscate, so the Bears can't attack him. His
/// requirement still applies to them, and they had to attack.
#[test]
fn a_creature_required_to_attack_its_controllers_planeswalker_had_to_attack() {
    let (mut runner, firkraag, gideon, bears) =
        gideon_answered_by(|scenario| free_aura(scenario, "Confiscate", CONFISCATE));
    let taken = &runner.state().objects[&gideon];
    assert_eq!(
        (taken.zone, taken.controller),
        (Zone::Battlefield, P0),
        "reach guard: P0 controls Gideon"
    );
    runner.advance_to_combat();
    let rejected = runner
        .declare_attackers(&[(bears, AttackTarget::Planeswalker(gideon))])
        .expect_err("P0's creature can't attack P0's planeswalker");
    assert!(
        format!("{rejected:?}").contains("can't attack Planeswalker"),
        "{rejected:?}"
    );

    declare(&mut runner, &[(bears, AttackTarget::Player(P1))]);
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 506.7: P0 turns Gideon Jura into a land with Imprisoned in the Moon, so he can't be
/// attacked (CR 506.3). He is still the Gideon the Bears are required to attack, and they
/// had to attack.
#[test]
fn a_creature_required_to_attack_a_planeswalker_turned_land_had_to_attack() {
    let (mut runner, firkraag, gideon, bears) = gideon_answered_by(|scenario| {
        free_aura(scenario, "Imprisoned in the Moon", IMPRISONED_IN_THE_MOON)
    });
    let imprisoned = &runner.state().objects[&gideon];
    assert_eq!(
        (imprisoned.zone, &imprisoned.card_types.core_types),
        (Zone::Battlefield, &vec![CoreType::Land]),
        "reach guard: Gideon is a land and not a planeswalker"
    );
    declare(&mut runner, &[(bears, AttackTarget::Player(P1))]);
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// Gideon Jura is in his owner's hand when attackers are declared. CR 506.7 does not say
/// whether his requirement still counts; the engine reads it as requiring nothing. The two
/// tests above are the positives.
#[test]
fn a_requirement_to_attack_a_planeswalker_that_left_does_not_count() {
    let (mut runner, firkraag, gideon, bears) =
        gideon_answered_by(|scenario| free_spell(scenario, "Boomerang", true, BOOMERANG));
    assert_eq!(runner.state().objects[&gideon].zone, Zone::Hand);
    declare(&mut runner, &[(bears, AttackTarget::Player(P1))]);
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(payoffs(&runner, firkraag), 0);
}

/// CR 603.4 + CR 506.4: Juggernaut is in its owner's hand when the trigger resolves,
/// and it still had to attack this combat.
#[test]
fn a_creature_that_left_combat_still_had_to_attack() {
    let (mut scenario, firkraag) = firkraag_table(2);
    let juggernaut = scenario
        .add_creature_from_oracle(P0, "Juggernaut", 5, 3, JUGGERNAUT)
        .as_artifact_creature()
        .id();
    let unsummon = free_spell(&mut scenario, "Unsummon", true, UNSUMMON);
    let mut runner = scenario.build();
    declare(&mut runner, &[(juggernaut, AttackTarget::Player(P1))]);
    play_until(&mut runner, |state| !state.stack.is_empty());
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_eq!(payoffs(&runner, firkraag), 0, "the trigger is waiting");

    let _ = runner.cast(unsummon).target_object(juggernaut).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&juggernaut].zone, Zone::Hand);
    assert!(runner
        .state()
        .combat
        .as_ref()
        .is_some_and(|combat| combat.attackers.is_empty()));
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the trigger is still waiting"
    );

    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 15);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 506.7: "this combat" is one combat phase. Goblin Assault makes Raging Goblin
/// attack in the first; it is gone before the second.
#[test]
fn had_to_attack_lasts_one_combat() {
    let (mut scenario, firkraag) = firkraag_table(2);
    let assault = scenario
        .add_enchantment_from_oracle(P0, "Goblin Assault", GOBLIN_ASSAULT)
        .id();
    let goblin = scenario
        .add_creature_to_hand(P0, "Raging Goblin", 1, 1)
        .from_oracle_text_with_keywords(&["Haste"], RAGING_GOBLIN)
        .with_subtypes(vec!["Goblin", "Berserker"])
        .with_mana_cost(ManaCost::zero())
        .id();
    let demystify = free_spell(&mut scenario, "Demystify", true, DEMYSTIFY);
    let relentless = free_spell(
        &mut scenario,
        "Relentless Assault",
        false,
        RELENTLESS_ASSAULT,
    );
    let mut runner = scenario.build();
    runner.cast(goblin).resolve();
    assert_ne!(
        runner.state().objects[&goblin].incarnation,
        0,
        "it entered through a real zone change"
    );
    declare(&mut runner, &[(goblin, AttackTarget::Player(P1))]);
    finish_combat(&mut runner);
    assert_eq!(payoffs(&runner, firkraag), 1);

    runner.cast(demystify).target_object(assault).resolve();
    assert_eq!(runner.state().objects[&assault].zone, Zone::Graveyard);
    runner.cast(relentless).resolve();
    play_until(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    declare(&mut runner, &[(goblin, AttackTarget::Player(P1))]);
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 508.4c: Boros Recruit enters attacking, so Goblin Assault never required it to
/// attack. The test above is the positive: a declared Goblin counts.
#[test]
fn a_creature_that_entered_attacking_did_not_have_to_attack() {
    let (mut scenario, firkraag) = firkraag_table(2);
    scenario.add_enchantment_from_oracle(P0, "Goblin Assault", GOBLIN_ASSAULT);
    let captain = scenario
        .add_creature(P0, "Preeminent Captain", 2, 2)
        .from_oracle_text_with_keywords(&["First strike"], PREEMINENT_CAPTAIN)
        .with_subtypes(vec!["Kithkin", "Soldier"])
        .id();
    let recruit = scenario
        .add_creature_to_hand(P0, "Boros Recruit", 1, 1)
        .from_oracle_text_with_keywords(&["First strike"], BOROS_RECRUIT)
        .with_subtypes(vec!["Goblin", "Soldier"])
        .id();
    let mut runner = scenario.build();
    declare(&mut runner, &[(captain, AttackTarget::Player(P1))]);
    play_until(&mut runner, |state| {
        state.objects[&recruit].zone == Zone::Battlefield
    });
    assert!(
        runner.state().combat.as_ref().is_some_and(|combat| combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == recruit)),
        "reach guard: it entered attacking"
    );
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 17);
    assert_eq!(payoffs(&runner, firkraag), 0);
}

/// CR 506.7 + CR 508.1h-j: Propaganda pauses the declaration after "had to attack" is
/// answered. The answer survives a save, and Goblin Assault leaving during the pause
/// does not change it. The test moves the enchantment itself, standing in for a payment
/// that removes the requirement: Skirk Prospector ("Sacrifice a Goblin: Add {R}.")
/// sacrificing Goblin Rabblemaster ("Other Goblin creatures you control attack each
/// combat if able.").
#[test]
fn the_answer_is_locked_before_an_attack_cost_is_paid() {
    let (mut scenario, firkraag) = firkraag_table(2);
    let assault = scenario
        .add_enchantment_from_oracle(P0, "Goblin Assault", GOBLIN_ASSAULT)
        .id();
    let raiders = scenario
        .add_creature(P0, "Mons's Goblin Raiders", 1, 1)
        .with_subtypes(vec!["Goblin"])
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_enchantment_from_oracle(P1, "Propaganda", PROPAGANDA);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (raiders, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P1)),
        ])
        .expect("the attack is legal");
    let WaitingFor::CombatTaxPayment {
        pending: CombatTaxPending::Attack {
            required_attackers, ..
        },
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected the tax, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(
        required_attackers
            .iter()
            .map(|attacker| attacker.object_id)
            .collect::<Vec<_>>(),
        vec![raiders]
    );

    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the state saves");
    let restored = serde_json::from_value::<PersistedGameState>(saved)
        .expect("the save decodes")
        .into_game_state()
        .expect("the save restores");
    let mut runner = GameRunner::from_state(restored);
    move_to_zone(
        runner.state_mut(),
        assault,
        Zone::Graveyard,
        &mut Vec::new(),
    );
    runner
        .act(GameAction::PayCombatTax { accept: true })
        .expect("four Islands pay {4}");
    assert_eq!(runner.state().combat.as_ref().unwrap().attackers.len(), 2);
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 17);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// The runner's game as this release saves it.
fn current_save(runner: &GameRunner) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the state saves")
}

/// The save as a release that did not record who had to attack would have written it.
fn old_save(runner: &GameRunner) -> serde_json::Value {
    let mut save = current_save(runner);
    save["state"]["combat"]
        .as_object_mut()
        .expect("reach guard: a combat is saved")
        .remove("required_attacker_incarnations_this_combat")
        .expect("the current save always has the record");
    if let Some(declaration) = save
        .pointer_mut("/state/waiting_for/data/pending/data")
        .and_then(serde_json::Value::as_object_mut)
    {
        declaration
            .remove("required_attackers")
            .expect("the current save always has the answer");
    }
    save
}

fn restore(save: serde_json::Value) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the save decodes")
        .into_game_state()
}

fn restored(save: serde_json::Value) -> GameRunner {
    GameRunner::from_state(restore(save).expect("the save restores"))
}

const REFUSED: Option<PersistedRestoreError> =
    Some(PersistedRestoreError::LegacyAttackRequirementsNotRestorable);

/// Juggernaut under P0's control, declared attacking P1.
fn juggernaut_attacks(scenario: GameScenario) -> GameRunner {
    let mut scenario = scenario;
    let juggernaut = scenario
        .add_creature_from_oracle(P0, "Juggernaut", 5, 3, JUGGERNAUT)
        .as_artifact_creature()
        .id();
    let mut runner = scenario.build();
    declare(&mut runner, &[(juggernaut, AttackTarget::Player(P1))]);
    runner
}

/// CR 506.7: an old save made after the declaration cannot say Juggernaut had to
/// attack, so Firkraag's ability would miss it. The same game saved now keeps it.
#[test]
fn an_old_save_made_after_attackers_were_declared_is_refused() {
    let (scenario, firkraag) = firkraag_table(2);
    let runner = juggernaut_attacks(scenario);
    assert_eq!(restore(old_save(&runner)).err(), REFUSED);

    let mut runner = restored(current_save(&runner));
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 15);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 506.7: the board a paused payment falls back to is a game too.
#[test]
fn an_old_recovery_board_is_refused() {
    let (scenario, _) = firkraag_table(2);
    let runner = juggernaut_attacks(scenario);
    let state = with_recovered_payment_board(runner.state().clone());
    let mut save =
        serde_json::to_value(PersistedGameState::capture(state)).expect("the state saves");
    assert_eq!(restore(save.clone()).err(), None);

    save["state"]["payment_transaction"]["recovered"]["state"]["combat"]
        .as_object_mut()
        .expect("reach guard: the recovery board has the combat")
        .remove("required_attacker_incarnations_this_combat")
        .expect("the current save always has the record");
    assert_eq!(restore(save).err(), REFUSED);
}

/// Nothing in this game asks whether a creature had to attack, so the old save loses
/// nothing.
#[test]
fn an_old_save_without_a_card_that_asks_loads() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let runner = juggernaut_attacks(scenario);
    let mut runner = restored(old_save(&runner));
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 15);
}

/// CR 506.7: the question is answered when attackers are declared, so an old save made
/// before that has nothing missing.
#[test]
fn an_old_save_made_before_attackers_were_declared_loads() {
    let (mut scenario, firkraag) = firkraag_table(2);
    let juggernaut = scenario
        .add_creature_from_oracle(P0, "Juggernaut", 5, 3, JUGGERNAUT)
        .as_artifact_creature()
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "reach guard: the declaration is next"
    );

    let mut runner = restored(old_save(&runner));
    runner
        .declare_attackers(&[(juggernaut, AttackTarget::Player(P1))])
        .expect("the attack is legal");
    finish_combat(&mut runner);
    assert_eq!(runner.life(P1), 15);
    assert_eq!(payoffs(&runner, firkraag), 1);
}

/// CR 506.7 + CR 508.1h: P0 attacks into Propaganda with Juggernaut, which had to
/// attack, or with Grizzly Bears, which did not. A current save records either answer.
/// An old one records none, and matters only if Firkraag is there to ask.
#[test]
fn an_old_save_made_while_an_attack_cost_is_pending_is_refused() {
    for (required, firkraag_there) in [(true, true), (false, true), (true, false)] {
        let (mut scenario, firkraag) = if firkraag_there {
            let (scenario, firkraag) = firkraag_table(2);
            (scenario, Some(firkraag))
        } else {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            (scenario, None)
        };
        let attacker = if required {
            scenario
                .add_creature_from_oracle(P0, "Juggernaut", 5, 3, JUGGERNAUT)
                .as_artifact_creature()
                .id()
        } else {
            scenario.add_creature(P0, "Grizzly Bears", 2, 2).id()
        };
        scenario.add_enchantment_from_oracle(P1, "Propaganda", PROPAGANDA);
        for _ in 0..2 {
            scenario.add_basic_land(P0, ManaColor::Blue);
        }
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .expect("the attack is legal");
        let WaitingFor::CombatTaxPayment {
            pending: CombatTaxPending::Attack {
                required_attackers, ..
            },
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected the tax, got {:?}", runner.state().waiting_for);
        };
        assert_eq!(required_attackers.len(), usize::from(required));

        let old = restore(old_save(&runner)).err();
        assert_eq!(old, if firkraag_there { REFUSED } else { None });

        let mut runner = restored(current_save(&runner));
        runner
            .act(GameAction::PayCombatTax { accept: true })
            .expect("two Islands pay {2}");
        finish_combat(&mut runner);
        assert_eq!(runner.life(P1), if required { 15 } else { 18 });
        if let Some(firkraag) = firkraag {
            assert_eq!(payoffs(&runner, firkraag), usize::from(required));
        }
    }
}

/// Drops the "had to attack" condition from every trigger, as a release that could not
/// read it saved the card. Returns how many it dropped.
fn without_the_condition(save: &mut serde_json::Value) -> usize {
    match save {
        serde_json::Value::Object(fields) => fields
            .iter_mut()
            .map(|(key, value)| {
                if key == "condition" && value.to_string().contains("HadToAttackThisCombat") {
                    *value = serde_json::Value::Null;
                    1
                } else {
                    without_the_condition(value)
                }
            })
            .sum(),
        serde_json::Value::Array(items) => items.iter_mut().map(without_the_condition).sum(),
        _ => 0,
    }
}

/// An old release's Firkraag does not ask. The card database gives it the current
/// ability during the restore, so the check has to come after that.
#[test]
fn an_old_save_is_refused_when_the_card_database_adds_the_question() {
    let db = crate::support::shared_card_db().expect("the integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Firkraag, Cunning Instigator", Zone::Battlefield, db);
    let runner = juggernaut_attacks(scenario);
    let mut save = old_save(&runner);
    assert!(
        without_the_condition(&mut save) >= 1,
        "reach guard: the saved card asked"
    );
    assert_eq!(
        restore(save.clone()).err(),
        None,
        "reach guard: the saved card no longer asks"
    );

    let refused = serde_json::from_value::<PersistedGameState>(save)
        .expect("the save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the save prepares")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        });
    assert_eq!(refused.err(), REFUSED);
}
