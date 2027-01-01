//! Issue #11091: an unless payment that would make a protected player sacrifice
//! or discard is not offered to them.
//!
//! Tamiyo, Collector of Tales: "Spells and abilities your opponents control
//! can't cause you to discard cards or sacrifice permanents." Sigarda, Host of
//! Herons prints the sacrifice half alone. Tamiyo's ruling: "If a spell or
//! ability an opponent controls states that something happens unless you
//! sacrifice a permanent (as Mogis, God of Slaughter does) or discard a card (as
//! Painful Quandary does), you can't choose to sacrifice or discard." That is
//! CR 614.17b, applied to the choice CR 118.12a gives the payer.
//!
//! The engine asks for an unless payment on four routes. Each one is driven
//! here through public actions:
//!
//! - one payer: Painful Quandary, Mogis, Tergrid's Lantern, Perplex;
//! - the APNAP poll of a player scope: Torment of Hailfire;
//! - the poll of simultaneous instances: Rottenmouth Viper;
//! - the aggregate token poll: Acererak the Archlich's clause (see
//!   [`ZOMBIE_UNLESS`]).

use engine::game::combat::AttackTarget;
use engine::game::elimination::eliminate_player;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityCost;
use engine::types::actions::{GameAction, UnlessCostBranch};
use engine::types::counter::CounterType;
use engine::types::events::LossReason;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const TAMIYO: &str = "Tamiyo, Collector of Tales";
const SIGARDA: &str = "Sigarda, Host of Herons";
const FANDANIEL_END_STEP: &str = "At the beginning of your end step, each opponent may sacrifice a nontoken creature of their choice. Each opponent who doesn't loses 2 life for each instant and sorcery card in your graveyard.";

/// Acererak the Archlich's clause as a spell, worded as in
/// `scoped_unless_sacrifice_token`. The printed trigger says "unless that player
/// sacrifices", which today reads as the attacking player instead of each
/// opponent, so the card itself does not reach the aggregate token poll.
const ZOMBIE_UNLESS: &str = "For each opponent, you create a 2/2 black Zombie creature token unless they sacrifice a creature.";

/// What one seat brings to the payment: a creature, a card in hand, and maybe a
/// permanent that protects them.
struct Seat {
    creature: ObjectId,
    card: ObjectId,
}

fn real(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("the integration card fixture is committed");
    scenario.add_real_card(player, name, zone, db)
}

fn seat(scenario: &mut GameScenario, player: PlayerId, protection: Option<&str>) -> Seat {
    if let Some(name) = protection {
        real(scenario, player, name, Zone::Battlefield);
    }
    Seat {
        creature: scenario.add_creature(player, "Grizzly Bears", 2, 2).id(),
        card: scenario.add_card_to_hand(player, "Filler Card"),
    }
}

impl Seat {
    fn assert_kept_everything(&self, runner: &GameRunner) {
        assert_eq!(runner.state().objects[&self.card].zone, Zone::Hand);
        assert_eq!(
            runner.state().objects[&self.creature].zone,
            Zone::Battlefield
        );
    }
}

fn black_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Payment {
    Discard,
    Sacrifice,
}

/// The payments the live unless prompt offers `player`, in offered order.
fn offered(runner: &GameRunner, player: PlayerId) -> Vec<Payment> {
    let (asked, costs) = match &runner.state().waiting_for {
        WaitingFor::UnlessPayment { player, cost, .. } => (player, std::slice::from_ref(cost)),
        WaitingFor::UnlessPaymentChooseCost { player, costs, .. } => (player, costs.as_slice()),
        other => panic!("expected {player:?}'s unless prompt, got {other:?}"),
    };
    assert_eq!(*asked, player);
    costs
        .iter()
        .map(|cost| match cost {
            AbilityCost::Discard { .. } => Payment::Discard,
            AbilityCost::Sacrifice(_) => Payment::Sacrifice,
            other => panic!("no printed payment here is {other:?}"),
        })
        .collect()
}

fn decline(runner: &mut GameRunner) {
    let action = match runner.state().waiting_for {
        WaitingFor::UnlessPaymentChooseCost { .. } => GameAction::ChooseUnlessCostBranch {
            choice: UnlessCostBranch::Decline,
        },
        _ => GameAction::PayUnlessCost { pay: false },
    };
    runner.act(action).expect("declining is always legal");
}

/// Take the one payment on offer with `object`.
fn pay_with(runner: &mut GameRunner, object: ObjectId) {
    runner
        .act(GameAction::PayUnlessCost { pay: true })
        .expect("the offered payment may be chosen");
    runner
        .act(GameAction::SelectCards {
            cards: vec![object],
        })
        .expect("the object is a legal payment");
}

/// The instruction has resolved and the game is back at priority.
fn assert_resolved(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

// ---------------------------------------------------------------------------
// One payer
// ---------------------------------------------------------------------------

/// P1's Painful Quandary sees P0 cast a spell.
fn quandary(protection: Option<&str>) -> (GameRunner, Seat) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real(&mut scenario, P1, "Painful Quandary", Zone::Battlefield);
    let payer = seat(&mut scenario, P0, protection);
    let spell = scenario
        .add_creature_to_hand_from_oracle(P0, "Ornithopter", 0, 2, "Flying")
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    (runner, payer)
}

#[test]
fn quandary_offers_a_tamiyo_controller_no_discard() {
    let (runner, payer) = quandary(Some(TAMIYO));
    assert_resolved(&runner);
    payer.assert_kept_everything(&runner);
    assert_eq!(runner.life(P0), 15);
}

/// Sigarda stops sacrifices, not discards.
#[test]
fn quandary_still_offers_the_discard_without_tamiyo() {
    for protection in [None, Some(SIGARDA)] {
        let (mut runner, payer) = quandary(protection);
        assert_eq!(offered(&runner, P0), [Payment::Discard], "{protection:?}");
        pay_with(&mut runner, payer.card);
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&payer.card].zone, Zone::Graveyard);
        assert_eq!(runner.life(P0), 20);
    }
}

/// "At the beginning of each opponent's upkeep, Mogis deals 2 damage to that
/// player unless they sacrifice a creature of their choice."
#[test]
fn mogis_offers_a_protected_player_no_sacrifice() {
    for protection in [TAMIYO, SIGARDA] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        real(
            &mut scenario,
            P1,
            "Mogis, God of Slaughter",
            Zone::Battlefield,
        );
        let payer = seat(&mut scenario, P0, Some(protection));
        let mut runner = scenario.build();
        runner.advance_to_upkeep();
        runner.advance_until_stack_empty();

        assert_resolved(&runner);
        payer.assert_kept_everything(&runner);
        assert_eq!(runner.life(P0), 18, "{protection}: Mogis deals its damage");
    }
}

/// P0 casts Shock at P1, holding `others` more cards, and P1 answers with
/// Perplex ("Counter target spell unless its controller discards their hand.").
fn perplexed_shock(protection: Option<&str>, others: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if let Some(name) = protection {
        real(&mut scenario, P0, name, Zone::Battlefield);
    }
    let shock = real(&mut scenario, P0, "Shock", Zone::Hand);
    let held = (0..others)
        .map(|_| scenario.add_card_to_hand(P0, "Filler Card"))
        .collect();
    let perplex = real(&mut scenario, P1, "Perplex", Zone::Hand);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Red)]);
    scenario.with_mana_pool(
        P1,
        vec![
            mana(ManaType::Blue),
            mana(ManaType::Black),
            mana(ManaType::Colorless),
        ],
    );
    let mut runner = scenario.build();
    runner.cast(shock).target_player(P1).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("Shock's controller passes to the opponent");
    runner.cast(perplex).target_object(shock).resolve();
    (runner, held)
}

/// Discarding an empty hand discards nothing, so Tamiyo has nothing to stop.
#[test]
fn perplex_lets_an_empty_handed_tamiyo_controller_keep_their_spell() {
    for protection in [Some(TAMIYO), None] {
        let (mut runner, _) = perplexed_shock(protection, 0);
        assert_eq!(offered(&runner, P0), [Payment::Discard], "{protection:?}");
        runner
            .act(GameAction::PayUnlessCost { pay: true })
            .expect("an empty hand may be discarded");
        runner.advance_until_stack_empty();

        assert_resolved(&runner);
        assert_eq!(runner.life(P1), 18, "{protection:?}: Shock resolves");
    }
}

#[test]
fn perplex_offers_a_tamiyo_controller_holding_cards_no_discard() {
    let (runner, held) = perplexed_shock(Some(TAMIYO), 1);
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&held[0]].zone, Zone::Hand);
    assert_eq!(runner.life(P1), 20, "Shock is countered");

    let (runner, _) = perplexed_shock(None, 1);
    assert_eq!(offered(&runner, P0), [Payment::Discard]);
}

/// P0 activates Tergrid's Lantern ("Target player loses 3 life unless they
/// sacrifice a nonland permanent of their choice or discard a card.").
fn lantern(protection: Option<&str>, target: PlayerId) -> (GameRunner, Seat) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lantern = real(&mut scenario, P0, "Tergrid's Lantern", Zone::Battlefield);
    let payer = seat(&mut scenario, target, protection);
    let mut runner = scenario.build();
    runner.activate(lantern, 0).target_player(target).resolve();
    (runner, payer)
}

#[test]
fn lantern_offers_a_sigarda_controller_only_the_discard() {
    let (mut runner, payer) = lantern(Some(SIGARDA), P1);
    assert_eq!(offered(&runner, P1), [Payment::Discard]);
    pay_with(&mut runner, payer.card);
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&payer.card].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), 20);

    let (mut runner, payer) = lantern(Some(SIGARDA), P1);
    decline(&mut runner);
    assert_resolved(&runner);
    payer.assert_kept_everything(&runner);
    assert_eq!(runner.life(P1), 17);
}

#[test]
fn lantern_offers_a_tamiyo_controller_nothing() {
    let (runner, payer) = lantern(Some(TAMIYO), P1);
    assert_resolved(&runner);
    payer.assert_kept_everything(&runner);
    assert_eq!(runner.life(P1), 17);
}

/// "Spells and abilities your OPPONENTS control": without a protected payer, or
/// with the payer's own Lantern, both payments are offered.
#[test]
fn lantern_offers_both_payments_when_no_opponent_forces_a_protected_payer() {
    for (protection, target) in [(None, P1), (Some(TAMIYO), P0)] {
        let (runner, _) = lantern(protection, target);
        assert_eq!(
            offered(&runner, target),
            [Payment::Sacrifice, Payment::Discard],
            "{protection:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// The APNAP poll: Torment of Hailfire
// ---------------------------------------------------------------------------

/// P0 casts Torment of Hailfire for `x`; `protections` are the opponents' in
/// turn order.
fn torment(x: u32, protections: &[Option<&str>]) -> (GameRunner, Vec<Seat>) {
    let players = u8::try_from(protections.len() + 1).unwrap();
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in 0..players {
        scenario.with_life(PlayerId(player), 20);
    }
    let torment = real(&mut scenario, P0, "Torment of Hailfire", Zone::Hand);
    scenario.with_mana_pool(P0, black_mana(x as usize + 2));
    let seats = (1..players)
        .zip(protections)
        .map(|(player, protection)| seat(&mut scenario, PlayerId(player), *protection))
        .collect();
    let mut runner = scenario.build();
    runner.cast(torment).x(x).resolve();
    (runner, seats)
}

#[test]
fn torment_offers_a_tamiyo_controller_nothing() {
    for x in [1, 2] {
        let (runner, seats) = torment(x, &[Some(TAMIYO)]);
        assert_resolved(&runner);
        seats[0].assert_kept_everything(&runner);
        assert_eq!(runner.life(P1), 20 - 3 * x as i32, "X = {x}");
    }
}

#[test]
fn torment_offers_a_sigarda_controller_only_the_discard() {
    let (mut runner, seats) = torment(1, &[Some(SIGARDA)]);
    assert_eq!(offered(&runner, P1), [Payment::Discard]);
    pay_with(&mut runner, seats[0].card);
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&seats[0].card].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), 20);
}

/// CR 101.4: a protected opponent is passed over wherever they sit in the poll,
/// and still loses the life.
#[test]
fn torment_asks_only_the_unprotected_opponent() {
    for (protections, asked, protected) in [
        ([Some(TAMIYO), None], P2, P1),
        ([None, Some(TAMIYO)], P1, P2),
    ] {
        let (mut runner, seats) = torment(1, &protections);
        assert_eq!(
            offered(&runner, asked),
            [Payment::Sacrifice, Payment::Discard]
        );
        assert_eq!(
            runner.life(protected),
            20,
            "CR 101.4: nothing happens before every choice is made"
        );
        runner
            .act(GameAction::ChooseUnlessCostBranch {
                choice: UnlessCostBranch::Pay { index: 1 },
            })
            .expect("the unprotected opponent may discard");
        let payer = &seats[usize::from(asked.0) - 1];
        runner
            .act(GameAction::SelectCards {
                cards: vec![payer.card],
            })
            .expect("the card is a legal payment");

        assert_resolved(&runner);
        assert_eq!(runner.state().objects[&payer.card].zone, Zone::Graveyard);
        assert_eq!(runner.life(asked), 20);
        seats[usize::from(protected.0) - 1].assert_kept_everything(&runner);
        assert_eq!(runner.life(protected), 17);
    }
}

// ---------------------------------------------------------------------------
// The simultaneous-instance poll: Rottenmouth Viper
// ---------------------------------------------------------------------------

/// P0's Rottenmouth Viper attacks P1 with one blight counter already on it, so
/// its trigger asks about two instances.
fn viper_attacks(protection: Option<&str>) -> (GameRunner, Seat) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let viper = real(&mut scenario, P0, "Rottenmouth Viper", Zone::Battlefield);
    let payer = seat(&mut scenario, P1, protection);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&viper)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Generic("blight".to_string()), 1);
    runner.pass_both_players();
    runner
        .declare_attackers(&[(viper, AttackTarget::Player(P1))])
        .expect("Viper attacks");
    runner.advance_until_stack_empty();
    (runner, payer)
}

#[test]
fn viper_offers_a_tamiyo_controller_nothing() {
    let (runner, payer) = viper_attacks(Some(TAMIYO));
    assert_resolved(&runner);
    payer.assert_kept_everything(&runner);
    assert_eq!(runner.life(P1), 12, "4 life for each of two counters");
}

#[test]
fn viper_offers_a_sigarda_controller_only_the_discard() {
    let (mut runner, payer) = viper_attacks(Some(SIGARDA));
    assert_eq!(offered(&runner, P1), [Payment::Discard]);
    pay_with(&mut runner, payer.card);
    assert_resolved(&runner);
    assert_eq!(runner.life(P1), 16, "the second instance has no card left");
}

#[test]
fn viper_offers_an_unprotected_player_both_payments() {
    let (runner, _) = viper_attacks(None);
    assert_eq!(offered(&runner, P1), [Payment::Sacrifice, Payment::Discard]);
}

// ---------------------------------------------------------------------------
// The aggregate token poll: Acererak the Archlich's clause
// ---------------------------------------------------------------------------

/// P0 casts the Zombie clause; `protections` are the opponents' in turn order.
fn zombie_poll(protections: &[Option<&str>]) -> (GameRunner, Vec<Seat>) {
    let players = u8::try_from(protections.len() + 1).unwrap();
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Zombie Clause", false, ZOMBIE_UNLESS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let seats = (1..players)
        .zip(protections)
        .map(|(player, protection)| seat(&mut scenario, PlayerId(player), *protection))
        .collect();
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    (runner, seats)
}

fn zombies(runner: &GameRunner) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.controller == P0 && object.name == "Zombie Token"
        })
        .count()
}

#[test]
fn token_poll_offers_protected_players_nothing() {
    for protections in [
        &[Some(TAMIYO)][..],
        &[Some(SIGARDA)],
        &[Some(TAMIYO), Some(SIGARDA)],
    ] {
        let (runner, seats) = zombie_poll(protections);
        assert_resolved(&runner);
        assert!(runner.state().pending_player_scope_unless_payment.is_none());
        for seat in &seats {
            seat.assert_kept_everything(&runner);
        }
        assert_eq!(zombies(&runner), protections.len(), "{protections:?}");
    }
}

#[test]
fn token_poll_asks_only_the_unprotected_opponent() {
    for (protections, asked) in [([Some(TAMIYO), None], P2), ([None, Some(TAMIYO)], P1)] {
        let (mut runner, seats) = zombie_poll(&protections);
        assert_eq!(offered(&runner, asked), [Payment::Sacrifice]);
        assert_eq!(zombies(&runner), 0, "CR 101.4: no token before the choice");
        let payer = &seats[usize::from(asked.0) - 1];
        pay_with(&mut runner, payer.creature);
        runner.advance_until_stack_empty();
        assert_resolved(&runner);
        assert_eq!(
            runner.state().objects[&payer.creature].zone,
            Zone::Graveyard
        );
        assert_eq!(zombies(&runner), 1, "one Zombie for the protected opponent");
    }
}

/// CR 800.4f: when the player being asked leaves, the poll reaches the protected
/// opponent, who is still not asked.
#[test]
fn token_poll_does_not_ask_a_protected_opponent_after_a_departure() {
    let (mut runner, seats) = zombie_poll(&[None, Some(TAMIYO)]);
    assert_eq!(offered(&runner, P1), [Payment::Sacrifice]);
    eliminate_player(
        runner.state_mut(),
        P1,
        LossReason::Conceded,
        &mut Vec::new(),
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    seats[1].assert_kept_everything(&runner);
    assert_eq!(zombies(&runner), 1);
}

// ---------------------------------------------------------------------------
// The same cause, read by an optional sacrifice
// ---------------------------------------------------------------------------

/// Fandaniel asks each opponent in turn, so the sacrifice runs with the
/// protected player as its acting player. The cause is still P0's ability, and
/// "If that spell or ability gives you the option to sacrifice a permanent ...
/// you can't take that option."
#[test]
fn fandaniel_offers_a_protected_player_no_sacrifice() {
    for protection in [None, Some(SIGARDA), Some(TAMIYO)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        scenario.add_creature_from_oracle(
            P0,
            "Fandaniel, Telophoroi Ascian",
            4,
            3,
            FANDANIEL_END_STEP,
        );
        scenario
            .add_spell_to_graveyard(P0, "Divination", false)
            .from_oracle_text("Draw two cards.");
        let payer = seat(&mut scenario, P1, protection);
        let mut runner = scenario.build();
        runner.advance_to_end_step();
        runner.advance_until_stack_empty();

        if protection.is_none() {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P1, .. }
                ),
                "reach guard: an unprotected opponent is asked, got {:?}",
                runner.state().waiting_for
            );
            continue;
        }
        assert_resolved(&runner);
        payer.assert_kept_everything(&runner);
        assert_eq!(runner.life(P1), 18, "{protection:?}");
    }
}
