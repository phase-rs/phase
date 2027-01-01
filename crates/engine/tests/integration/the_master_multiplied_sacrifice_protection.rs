//! Printed-card witnesses for The Master, Multiplied: "Triggered abilities you
//! control can't cause you to sacrifice or exile creature tokens you control."
//!
//! CR 609.3: an instruction that would do it does nothing, and CR 614.17b: a
//! player can't choose to pay a cost that includes it. The ability reads only
//! triggered abilities its controller controls, so costs, spells, activated
//! abilities and opponents' triggers are the controls.
//!
//! All cards come from the shared fixture; play uses GameRunner actions.
//! The myriad tests claim only that the tokens stay. They say nothing about
//! how myriad's "you may" is offered or what its tokens may attack.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, TargetRef};
use engine::types::actions::{GameAction, ResolutionOptionalPaymentChoice, UnlessCostBranch};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const MASTER: &str = "The Master, Multiplied";

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

/// Three players in P0's main phase, P0 with a full mana pool, every library stocked.
fn table() -> GameScenario {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
    .collect();
    s.with_mana_pool(P0, mana);
    for player in [P0, P1, P2] {
        for _ in 0..8 {
            card(&mut s, player, "Forest", Zone::Library);
        }
    }
    s
}

fn lands(s: &mut GameScenario, player: PlayerId, color: ManaColor, count: usize) {
    for _ in 0..count {
        s.add_basic_land(player, color);
    }
}

fn on_battlefield(r: &GameRunner, id: ObjectId) -> bool {
    r.state()
        .objects
        .get(&id)
        .is_some_and(|object| object.zone == Zone::Battlefield)
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn hand_size(r: &GameRunner, player: PlayerId) -> usize {
    r.state().players[usize::from(player.0)].hand.len()
}

fn tokens(r: &GameRunner, player: PlayerId, name: &str) -> Vec<ObjectId> {
    r.state()
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield
                && object.is_token
                && object.controller == player
                && object.name == name
        })
        .map(|object| object.id)
        .collect()
}

fn exact(actual: &[ObjectId], expected: &[ObjectId]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for id in expected {
        assert!(actual.contains(id), "{id:?} missing from {actual:?}");
    }
}

fn settled(r: &GameRunner) -> bool {
    r.state().stack.is_empty() && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
}

fn holds_priority(r: &GameRunner, player: PlayerId) -> bool {
    match r.state().waiting_for {
        WaitingFor::Priority { player: holder } => holder == player,
        _ => false,
    }
}

/// What `drive` answers to every "you may" on the way.
#[derive(Clone, Copy)]
enum Offers {
    Accept,
    /// An offer the test did not name is a failure.
    Refuse,
}

/// Pass priority, declare no combat and keep trigger order until `until`
/// holds. Any prompt the test did not name fails here.
fn drive(r: &mut GameRunner, offers: Offers, until: impl Fn(&GameRunner) -> bool) {
    for _ in 0..400 {
        if until(r) {
            return;
        }
        match (r.state().waiting_for.clone(), offers) {
            (WaitingFor::Priority { .. }, _) => {
                r.pass_holding_team().expect("pass priority");
            }
            (WaitingFor::DeclareAttackers { .. }, _) => {
                r.declare_attackers(&[]).expect("declare no attackers");
            }
            (WaitingFor::DeclareBlockers { .. }, _) => {
                r.declare_blockers(&[]).expect("declare no blockers");
            }
            (WaitingFor::OrderTriggers { triggers, .. }, _) => {
                r.act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .expect("keep the offered order");
            }
            (WaitingFor::OptionalEffectChoice { .. }, Offers::Accept) => decide(r, true),
            (other, _) => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("never got there: {:?}", r.state().waiting_for);
}

fn finish(r: &mut GameRunner) {
    drive(r, Offers::Refuse, settled);
}

fn decide(r: &mut GameRunner, accept: bool) {
    r.act(GameAction::DecideOptionalEffect { accept })
        .expect("answer the offer");
}

fn select(r: &mut GameRunner, cards: &[ObjectId]) {
    r.act(GameAction::SelectCards {
        cards: cards.to_vec(),
    })
    .expect("select the cards");
}

fn attack(r: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
    drive(r, Offers::Refuse, |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(defender)))
        .collect();
    r.declare_attackers(&attacks).expect("declare the attack");
}

/// `player`'s next main phase, with that player holding priority.
fn main_of(r: &mut GameRunner, player: PlayerId) {
    drive(r, Offers::Refuse, |r| {
        r.state().active_player == player
            && r.state().phase == Phase::PreCombatMain
            && holds_priority(r, player)
    });
}

/// P0 casts Raise the Alarm.
fn raise(r: &mut GameRunner, spell: ObjectId) -> [ObjectId; 2] {
    r.cast(spell).resolve();
    assert!(settled(r), "{:?}", r.state().waiting_for);
    tokens(r, P0, "Soldier")
        .try_into()
        .expect("two Soldier tokens")
}

/// P0 casts Quasiduplicate on `original`.
fn copy(r: &mut GameRunner, spell: ObjectId, original: ObjectId) -> ObjectId {
    let name = r.state().objects[&original].name.clone();
    let before = tokens(r, P0, &name);
    r.cast(spell).target_object(original).resolve();
    let made: Vec<_> = tokens(r, P0, &name)
        .into_iter()
        .filter(|id| !before.contains(id))
        .collect();
    assert_eq!(made.len(), 1, "one token copy of {name}");
    made[0]
}

/// Replace a nontoken Master with a token copy of it, so P0 has no nontoken
/// creature left to pay with.
fn token_master(
    r: &mut GameRunner,
    quasi: ObjectId,
    murder: ObjectId,
    master: ObjectId,
) -> ObjectId {
    let token = copy(r, quasi, master);
    r.cast(murder).target_object(master).resolve();
    assert_eq!(zone(r, master), Zone::Graveyard);
    assert!(settled(r) && on_battlefield(r, token));
    token
}

/// The list `player` is offered to sacrifice from.
fn sacrifice_list(r: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    match &r.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player: who, cards, ..
        } if *who == player => cards.clone(),
        other => panic!("expected {player:?}'s sacrifice, got {other:?}"),
    }
}

/// End of combat with the "exile the tokens" trigger waiting on the stack.
fn to_myriad_exile(r: &mut GameRunner) {
    drive(r, Offers::Accept, |r| {
        r.state().phase == Phase::EndCombat
            && !r.state().stack.is_empty()
            && matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 })
    });
}

// T1. CR 702.116a + CR 609.3: the end-of-combat trigger is P0's, so it can't
// exile the token.
#[test]
fn the_masters_myriad_token_outlives_combat() {
    for (name, stays) in [(MASTER, true), ("Broodbirth Viper", false)] {
        let mut s = table();
        let attacker = card(&mut s, P0, name, Zone::Battlefield);
        let mut r = s.build();
        attack(&mut r, &[attacker], P1);
        to_myriad_exile(&mut r);
        let made = tokens(&r, P0, name);
        assert_eq!(made.len(), 1, "one myriad token at the third player");
        finish(&mut r);
        assert_eq!(on_battlefield(&r, made[0]), stays, "{name}");
        assert!(on_battlefield(&r, attacker));
    }
}

// T2. CR 704.5j: the tokens keep multiplying and no legend-rule choice opens.
#[test]
fn the_masters_tokens_multiply_on_the_next_attack() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let mut r = s.build();
    attack(&mut r, &[master], P1);
    to_myriad_exile(&mut r);
    finish(&mut r);
    let first = tokens(&r, P0, MASTER);
    assert_eq!(first.len(), 1);

    main_of(&mut r, P1);
    main_of(&mut r, P0);
    attack(&mut r, &[master, first[0]], P1);
    to_myriad_exile(&mut r);
    finish(&mut r);
    let all = tokens(&r, P0, MASTER);
    assert_eq!(all.len(), 3, "each attacker made one more");
    assert!(all.contains(&first[0]) && on_battlefield(&r, master));
}

// T2, paired case. CR 704.5j: without The Master a legendary token does collide.
#[test]
fn another_legends_token_copy_still_opens_the_legend_choice() {
    let mut s = table();
    let braids = card(&mut s, P0, "Braids, Arisen Nightmare", Zone::Battlefield);
    let quasi = card(&mut s, P0, "Quasiduplicate", Zone::Hand);
    let mut r = s.build();
    let token = copy(&mut r, quasi, braids);
    match &r.state().waiting_for {
        WaitingFor::ChooseLegend {
            player: P0,
            candidates,
            ..
        } => exact(candidates, &[braids, token]),
        other => panic!("expected the legend rule, got {other:?}"),
    }
}

// T3. CR 704.5j: creature tokens are outside the "legend rule"; nontokens aren't.
#[test]
fn the_legend_rule_counts_only_nontoken_masters() {
    let mut s = table();
    let first = card(&mut s, P0, MASTER, Zone::Battlefield);
    let second = card(&mut s, P0, MASTER, Zone::Hand);
    let quasi = card(&mut s, P0, "Quasiduplicate", Zone::Hand);
    let mut r = s.build();
    let token = copy(&mut r, quasi, first);
    assert!(settled(&r), "{:?}", r.state().waiting_for);
    assert!(on_battlefield(&r, first) && on_battlefield(&r, token));

    r.cast(second).resolve();
    match &r.state().waiting_for {
        WaitingFor::ChooseLegend {
            player: P0,
            candidates,
            ..
        } => exact(candidates, &[first, second]),
        other => panic!("expected the legend rule, got {other:?}"),
    }
    r.act(GameAction::ChooseLegend { keep: first })
        .expect("keep the first Master");
    assert!(settled(&r));
    assert!(on_battlefield(&r, first) && on_battlefield(&r, token));
    assert_eq!(zone(&r, second), Zone::Graveyard);
}

// T4. CR 604.1: the protection is read when the trigger resolves, from any
// Master then on the battlefield, a token copy included.
#[test]
fn killing_the_master_in_response_leaves_the_tokens_unprotected() {
    for with_copy in [false, true] {
        let mut s = table();
        let master = card(&mut s, P0, MASTER, Zone::Battlefield);
        let viper = card(&mut s, P0, "Broodbirth Viper", Zone::Battlefield);
        let quasi = card(&mut s, P0, "Quasiduplicate", Zone::Hand);
        let murder = card(&mut s, P0, "Murder", Zone::Hand);
        lands(&mut s, P0, ManaColor::Black, 3);
        let mut r = s.build();
        if with_copy {
            copy(&mut r, quasi, master);
        }
        attack(&mut r, &[viper], P1);
        to_myriad_exile(&mut r);
        let made = tokens(&r, P0, "Broodbirth Viper");
        assert_eq!(made.len(), 1);
        r.cast(murder).target_object(master).commit();
        finish(&mut r);
        assert_eq!(zone(&r, master), Zone::Graveyard);
        assert_eq!(on_battlefield(&r, made[0]), with_copy);
    }
}

// T5. CR 702.110b + CR 609.3: a creature that can't be sacrificed isn't exploited.
#[test]
fn exploit_cannot_take_a_creature_token_from_the_master() {
    for (take_token, accept) in [(true, true), (false, true), (false, false)] {
        let mut s = table();
        card(&mut s, P0, MASTER, Zone::Battlefield);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
        let stinger = card(&mut s, P0, "Fell Stinger", Zone::Hand);
        let mut r = s.build();
        let [token, _] = raise(&mut r, alarm);
        let victim = if take_token { token } else { bears };
        r.cast(stinger).commit();

        let (mut events, mut picks, mut offers) = (Vec::<GameEvent>::new(), 0, 0);
        for _ in 0..64 {
            if settled(&r) {
                break;
            }
            match r.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    events.extend(r.pass_holding_team().expect("pass priority"));
                }
                WaitingFor::TriggerTargetSelection {
                    player: P0,
                    target_slots,
                    selection,
                    ..
                } => {
                    let legal = &target_slots[selection.current_slot].legal_targets;
                    let victim = TargetRef::Object(victim);
                    let target = if legal.contains(&victim) {
                        picks += 1;
                        victim
                    } else {
                        TargetRef::Player(P0)
                    };
                    let result = r
                        .act(GameAction::ChooseTarget {
                            target: Some(target),
                        })
                        .expect("choose the target");
                    events.extend(result.events);
                }
                WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                    offers += 1;
                    let result = r
                        .act(GameAction::DecideOptionalEffect { accept })
                        .expect("answer exploit");
                    events.extend(result.events);
                }
                other => panic!("unexpected prompt: {other:?}"),
            }
        }
        assert!(settled(&r), "{:?}", r.state().waiting_for);
        assert_eq!((picks, offers), (1, 1), "exploit was offered");
        assert!(on_battlefield(&r, stinger));

        let exploited = accept && !take_token;
        assert_eq!(on_battlefield(&r, victim), !exploited);
        assert_eq!(
            events
                .iter()
                .any(|event| matches!(event, GameEvent::CreatureExploited { .. })),
            exploited
        );
        assert_eq!(hand_size(&r, P0), if exploited { 2 } else { 0 });
        assert_eq!(r.life(P0), if exploited { 18 } else { 20 });
    }
}

/// P0's next upkeep, at Contamination's "unless you sacrifice a creature".
fn to_contamination_prompt(r: &mut GameRunner) {
    drive(r, Offers::Refuse, |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        )
    });
    assert_eq!(
        (r.state().active_player, r.state().phase),
        (P0, Phase::Upkeep)
    );
}

fn pay_unless(r: &mut GameRunner, pay: bool) {
    r.act(GameAction::PayUnlessCost { pay })
        .expect("answer the unless cost");
}

fn unless_sacrifice_list(r: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    match &r.state().waiting_for {
        WaitingFor::WardSacrificeChoice {
            player: who,
            permanents,
            ..
        } if *who == player => permanents.clone(),
        other => panic!("expected {player:?}'s unless sacrifice, got {other:?}"),
    }
}

// T6a. CR 118.12a + CR 614.17b: with only a protected token, paying can't be
// chosen, so no payment is offered and the enchantment goes. Angel of Jubilation
// bars only costs to cast or activate, so it changes nothing.
#[test]
fn a_protected_token_cannot_pay_contaminations_upkeep() {
    for with_angel in [false, true] {
        let mut s = table();
        let master = card(&mut s, P0, MASTER, Zone::Battlefield);
        let contamination = card(&mut s, P0, "Contamination", Zone::Battlefield);
        let quasi = card(&mut s, P0, "Quasiduplicate", Zone::Hand);
        let murder = card(&mut s, P0, "Murder", Zone::Hand);
        if with_angel {
            card(&mut s, P1, "Angel of Jubilation", Zone::Battlefield);
        }
        let mut r = s.build();
        let token = token_master(&mut r, quasi, murder, master);
        // An offer to pay here would be an unexpected prompt.
        drive(&mut r, Offers::Refuse, |r| {
            zone(r, contamination) == Zone::Graveyard
        });
        assert_eq!(
            (r.state().active_player, r.state().phase),
            (P0, Phase::Upkeep)
        );
        assert!(on_battlefield(&r, token));
    }
}

// T6b. CR 614.17b: only the nontokens are offered while The Master is there.
#[test]
fn contamination_offers_only_nontoken_creatures_beside_the_master() {
    for with_master in [true, false] {
        let mut s = table();
        let master = with_master.then(|| card(&mut s, P0, MASTER, Zone::Battlefield));
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let contamination = card(&mut s, P0, "Contamination", Zone::Battlefield);
        let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
        let mut r = s.build();
        let [token, other] = raise(&mut r, alarm);
        to_contamination_prompt(&mut r);
        pay_unless(&mut r, true);
        let offered = unless_sacrifice_list(&r, P0);
        let paid = match master {
            Some(master) => {
                exact(&offered, &[master, bears]);
                bears
            }
            None => {
                exact(&offered, &[bears, token, other]);
                token
            }
        };
        select(&mut r, &[paid]);
        finish(&mut r);
        assert!(!on_battlefield(&r, paid));
        assert!(on_battlefield(&r, contamination), "the cost was paid");
        assert_eq!(on_battlefield(&r, token), with_master);
        assert!(on_battlefield(&r, other));
    }
}

// T6c. CR 118.12a + CR 614.17b: a total-power cost leaves the token out too.
#[test]
fn phyrexian_dreadnoughts_cost_offers_only_nontokens_beside_the_master() {
    for with_master in [true, false] {
        let mut s = table();
        let master = with_master.then(|| card(&mut s, P0, MASTER, Zone::Battlefield));
        let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
        let dreadnought = card(&mut s, P0, "Phyrexian Dreadnought", Zone::Hand);
        let mut r = s.build();
        let [token, other] = raise(&mut r, alarm);
        r.cast(dreadnought).commit();
        drive(&mut r, Offers::Refuse, |r| {
            matches!(
                r.state().waiting_for,
                WaitingFor::UnlessPayment { player: P0, .. }
            )
        });
        pay_unless(&mut r, true);
        let offered = unless_sacrifice_list(&r, P0);
        // The Dreadnought's own 12 power pays the cost.
        match master {
            Some(master) => {
                exact(&offered, &[dreadnought, master]);
                select(&mut r, &[dreadnought]);
            }
            None => {
                exact(&offered, &[dreadnought, token, other]);
                select(&mut r, &[dreadnought, token]);
            }
        }
        finish(&mut r);
        assert_eq!(zone(&r, dreadnought), Zone::Graveyard);
        assert_eq!(on_battlefield(&r, token), with_master);
        assert!(on_battlefield(&r, other));
    }
}

// T6d. CR 614.17b + CR 609.3: with only protected tokens the total power can't be
// reached, so no payment is offered; the token Dreadnought can't be sacrificed either.
#[test]
fn a_token_dreadnought_offers_no_payment_with_only_protected_tokens() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let dreadnought = card(&mut s, P0, "Phyrexian Dreadnought", Zone::Battlefield);
    let quasis = [(); 2].map(|()| card(&mut s, P0, "Quasiduplicate", Zone::Hand));
    let murders = [(); 2].map(|()| card(&mut s, P0, "Murder", Zone::Hand));
    let mut r = s.build();
    let token = token_master(&mut r, quasis[0], murders[0], master);
    r.cast(quasis[1]).target_object(dreadnought).commit();
    drive(&mut r, Offers::Refuse, |r| {
        !tokens(r, P0, "Phyrexian Dreadnought").is_empty()
    });
    assert_eq!(r.state().stack.len(), 1, "the enters trigger is waiting");
    r.cast(murders[1]).target_object(dreadnought).commit();
    drive(&mut r, Offers::Refuse, |r| {
        zone(r, dreadnought) == Zone::Graveyard
    });
    assert_eq!(r.state().stack.len(), 1, "the enters trigger is waiting");
    // An offer to pay here would be an unexpected prompt.
    finish(&mut r);
    assert!(on_battlefield(&r, token));
    assert_eq!(tokens(&r, P0, "Phyrexian Dreadnought").len(), 1);
}

/// Crypt Lurker's "sacrifice a creature or discard a creature card": the
/// printed index of each branch on offer.
fn lurker_branches(r: &GameRunner) -> (Option<usize>, Option<usize>) {
    match &r.state().waiting_for {
        WaitingFor::ResolutionOptionalPaymentChoice {
            player: P0, costs, ..
        } => {
            let index = |want: fn(&AbilityCost) -> bool| {
                costs
                    .iter()
                    .find(|option| want(&option.cost))
                    .map(|option| option.index)
            };
            (
                index(|cost| matches!(cost, AbilityCost::Sacrifice(_))),
                index(|cost| matches!(cost, AbilityCost::Discard { .. })),
            )
        }
        other => panic!("expected Crypt Lurker's payment, got {other:?}"),
    }
}

fn at_lurker_payment(r: &GameRunner) -> bool {
    matches!(
        r.state().waiting_for,
        WaitingFor::ResolutionOptionalPaymentChoice { .. }
    )
}

fn pay_branch(r: &mut GameRunner, index: Option<usize>) {
    r.act(GameAction::ChooseResolutionOptionalPaymentBranch {
        choice: ResolutionOptionalPaymentChoice::Pay {
            index: index.expect("the branch is on offer"),
        },
    })
    .expect("choose the branch");
}

fn cost_list(r: &GameRunner) -> Vec<ObjectId> {
    match &r.state().waiting_for {
        WaitingFor::PayCost {
            player: P0,
            choices,
            ..
        } => choices.clone(),
        other => panic!("expected P0's cost selection, got {other:?}"),
    }
}

// T7a. CR 608.2d + CR 614.17b: the token isn't a payment, the other creatures
// are, and the discard branch is untouched.
#[test]
fn crypt_lurkers_payment_offers_nontokens_beside_the_master() {
    for discard in [false, true] {
        let mut s = table();
        let master = card(&mut s, P0, MASTER, Zone::Battlefield);
        let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
        let lurker = card(&mut s, P0, "Crypt Lurker", Zone::Hand);
        let bears = discard.then(|| card(&mut s, P0, "Grizzly Bears", Zone::Hand));
        let mut r = s.build();
        let soldiers = raise(&mut r, alarm);
        r.cast(lurker).commit();
        drive(&mut r, Offers::Accept, at_lurker_payment);
        let (sacrifice_branch, discard_branch) = lurker_branches(&r);
        if let Some(bears) = bears {
            pay_branch(&mut r, discard_branch);
            if !settled(&r) && zone(&r, bears) == Zone::Hand {
                select(&mut r, &[bears]);
            }
            finish(&mut r);
            assert_eq!(zone(&r, bears), Zone::Graveyard);
            assert!(on_battlefield(&r, lurker));
        } else {
            assert_eq!(discard_branch, None);
            pay_branch(&mut r, sacrifice_branch);
            exact(&cost_list(&r), &[lurker, master]);
            select(&mut r, &[lurker]);
            finish(&mut r);
            assert_eq!(zone(&r, lurker), Zone::Graveyard);
        }
        assert_eq!(hand_size(&r, P0), 1, "the payment drew a card");
        assert!(on_battlefield(&r, master));
        assert!(soldiers.iter().all(|&id| on_battlefield(&r, id)));
    }
}

// T7b. CR 608.2d: with only a protected token there is nothing to pay with, so
// no choice opens and nothing is drawn.
#[test]
fn crypt_lurkers_payment_is_impossible_with_only_a_protected_token() {
    for with_bears in [false, true] {
        let mut s = table();
        let master = card(&mut s, P0, MASTER, Zone::Battlefield);
        let quasi = card(&mut s, P0, "Quasiduplicate", Zone::Hand);
        let murders = [(); 2].map(|()| card(&mut s, P0, "Murder", Zone::Hand));
        let lurker = card(&mut s, P0, "Crypt Lurker", Zone::Hand);
        let bears = with_bears.then(|| card(&mut s, P0, "Grizzly Bears", Zone::Battlefield));
        let mut r = s.build();
        let token = token_master(&mut r, quasi, murders[0], master);
        r.cast(lurker).commit();
        drive(&mut r, Offers::Refuse, |r| on_battlefield(r, lurker));
        assert_eq!(r.state().stack.len(), 1, "the enters trigger is waiting");
        r.cast(murders[1]).target_object(lurker).commit();
        drive(&mut r, Offers::Refuse, |r| {
            zone(r, lurker) == Zone::Graveyard
        });
        assert_eq!(r.state().stack.len(), 1, "the enters trigger is waiting");
        if let Some(bears) = bears {
            drive(&mut r, Offers::Accept, at_lurker_payment);
            let (sacrifice_branch, _) = lurker_branches(&r);
            pay_branch(&mut r, sacrifice_branch);
            exact(&cost_list(&r), &[bears]);
            select(&mut r, &[bears]);
            finish(&mut r);
            assert_eq!(zone(&r, bears), Zone::Graveyard);
        } else {
            // A payment choice here would be an unexpected prompt.
            drive(&mut r, Offers::Accept, settled);
        }
        assert_eq!(hand_size(&r, P0), usize::from(with_bears));
        assert!(on_battlefield(&r, token));
    }
}

/// Resolve a cast Cataclysmic Gearhulk. Each category keeps the first of `keep`
/// eligible for it, else its first candidate. Returns who was asked.
fn sweep(r: &mut GameRunner, keep: &[ObjectId]) -> Vec<PlayerId> {
    let mut asked = Vec::new();
    loop {
        drive(r, Offers::Refuse, |r| {
            settled(r) || matches!(r.state().waiting_for, WaitingFor::CategoryChoice { .. })
        });
        let WaitingFor::CategoryChoice {
            player,
            eligible_per_category,
            ..
        } = r.state().waiting_for.clone()
        else {
            return asked;
        };
        asked.push(player);
        let choices = eligible_per_category
            .iter()
            .map(|eligible| {
                keep.iter()
                    .find(|id| eligible.contains(id))
                    .or(eligible.first())
                    .copied()
            })
            .collect();
        r.act(GameAction::SelectCategoryPermanents { choices })
            .expect("keep one of each");
    }
}

// T8. CR 701.21a + CR 609.3: "sacrifices the rest" passes over P0's creature
// tokens and nothing else.
#[test]
fn your_gearhulk_spares_your_creature_tokens() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let inspector = card(&mut s, P0, "Thraben Inspector", Zone::Hand);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let gearhulk = card(&mut s, P0, "Cataclysmic Gearhulk", Zone::Hand);
    let [kept, lost] = [(); 2].map(|()| card(&mut s, P1, "Grizzly Bears", Zone::Battlefield));
    let mut r = s.build();
    r.cast(inspector).resolve();
    let clue = tokens(&r, P0, "Clue");
    assert_eq!(clue.len(), 1);
    let soldiers = raise(&mut r, alarm);
    r.cast(gearhulk).commit();
    let asked = sweep(&mut r, &[master, gearhulk, kept]);
    assert!(asked.contains(&P0), "{asked:?}");
    assert!([master, gearhulk, kept]
        .iter()
        .all(|&id| on_battlefield(&r, id)));
    assert!(soldiers.iter().all(|&id| on_battlefield(&r, id)));
    for id in [bears, inspector, lost] {
        assert_eq!(zone(&r, id), Zone::Graveyard);
    }
    assert!(!on_battlefield(&r, clue[0]), "a Clue is not a creature");
}

// T9a. CR 109.5: P1's trigger is not one P0 controls, even while P0 is the
// player acting on it, so P0 may sacrifice a token to it.
#[test]
fn an_opponents_braids_still_accepts_your_creature_token() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let braids = card(&mut s, P1, "Braids, Arisen Nightmare", Zone::Battlefield);
    let fodder = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let spared = card(&mut s, P2, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();
    let [token, other] = raise(&mut r, alarm);
    main_of(&mut r, P1);
    let hand = hand_size(&r, P1);

    let mut offered = Vec::new();
    loop {
        drive(&mut r, Offers::Refuse, |r| {
            (settled(r) && r.state().phase == Phase::End && !on_battlefield(r, fodder))
                || matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { .. } | WaitingFor::EffectZoneChoice { .. }
                )
        });
        match r.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => decide(&mut r, player != P2),
            WaitingFor::EffectZoneChoice { player: P1, .. } => select(&mut r, &[fodder]),
            WaitingFor::EffectZoneChoice {
                player: P0, cards, ..
            } => {
                assert!(offered.is_empty(), "P0 is asked once");
                offered = cards;
                select(&mut r, &[token]);
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    exact(&offered, &[master, token, other]);
    assert!(!on_battlefield(&r, token));
    assert!([master, other, braids, spared]
        .iter()
        .all(|&id| on_battlefield(&r, id)));
    // P0 sacrificed; P2 declined.
    assert_eq!((r.life(P0), r.life(P2)), (20, 18));
    assert_eq!(hand_size(&r, P1), hand + 1);
}

/// Drive to `player`'s sacrifice from an "each player sacrifices" trigger.
fn to_sacrifice(r: &mut GameRunner, player: PlayerId) {
    drive(r, Offers::Refuse, |r| match &r.state().waiting_for {
        WaitingFor::EffectZoneChoice { player: who, .. } => *who == player,
        _ => false,
    });
}

// T9b. CR 109.5: the same for an opponent's "each player sacrifices".
#[test]
fn an_opponents_executioner_still_accepts_your_creature_token() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let executioner = card(&mut s, P1, "Merciless Executioner", Zone::Hand);
    lands(&mut s, P1, ManaColor::Black, 3);
    let mut r = s.build();
    let [token, other] = raise(&mut r, alarm);
    main_of(&mut r, P1);
    r.cast(executioner).commit();
    to_sacrifice(&mut r, P0);
    exact(&sacrifice_list(&r, P0), &[master, token, other]);
    select(&mut r, &[token]);
    finish(&mut r);
    assert!(!on_battlefield(&r, token));
    assert!(on_battlefield(&r, master) && on_battlefield(&r, other));
}

/// P1 casts Cataclysmic Gearhulk against P0's `keeper`, two Grizzly Bears and
/// two Soldier tokens and P2's two Grizzly Bears. P0 keeps `keeper` and P2 the
/// first of its Bears. Returns `keeper`, P0's Bears, the Soldiers and P2's Bears.
fn opposing_gearhulk(
    keeper: &str,
) -> (
    GameRunner,
    ObjectId,
    [ObjectId; 2],
    [ObjectId; 2],
    [ObjectId; 2],
) {
    let mut s = table();
    let kept = card(&mut s, P0, keeper, Zone::Battlefield);
    let [mine, theirs] = [P0, P2]
        .map(|player| [(); 2].map(|()| card(&mut s, player, "Grizzly Bears", Zone::Battlefield)));
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let gearhulk = card(&mut s, P1, "Cataclysmic Gearhulk", Zone::Hand);
    lands(&mut s, P1, ManaColor::White, 5);
    let mut r = s.build();
    let soldiers = raise(&mut r, alarm);
    main_of(&mut r, P1);
    r.cast(gearhulk).commit();
    let asked = sweep(&mut r, &[kept, theirs[0]]);
    assert!(asked.contains(&P0) && asked.contains(&P2), "{asked:?}");
    assert!(on_battlefield(&r, gearhulk));
    (r, kept, mine, soldiers, theirs)
}

// T10a. CR 101.2 + CR 609.3: Sigarda's controller sacrifices nothing to an
// opponent's sweep; the unprotected player still does.
#[test]
fn an_opponents_gearhulk_cannot_sweep_sigardas_controller() {
    let (r, sigarda, mine, soldiers, theirs) = opposing_gearhulk("Sigarda, Host of Herons");
    assert!(on_battlefield(&r, sigarda));
    assert!(mine
        .iter()
        .chain(&soldiers)
        .all(|&id| on_battlefield(&r, id)));
    assert!(on_battlefield(&r, theirs[0]));
    assert_eq!(zone(&r, theirs[1]), Zone::Graveyard);
}

// T10b. CR 109.5: The Master doesn't answer for a trigger P1 controls.
#[test]
fn an_opponents_gearhulk_still_sweeps_your_creature_tokens() {
    let (r, master, mine, soldiers, theirs) = opposing_gearhulk(MASTER);
    assert!(on_battlefield(&r, master) && on_battlefield(&r, theirs[0]));
    assert!(!soldiers.iter().any(|&id| on_battlefield(&r, id)));
    for id in [mine[0], mine[1], theirs[1]] {
        assert_eq!(zone(&r, id), Zone::Graveyard);
    }
}

// T11. CR 602.2b + CR 601.2h: activation and casting costs aren't triggered abilities.
#[test]
fn ordinary_costs_may_sacrifice_a_creature_token_beside_the_master() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let seer = card(&mut s, P0, "Viscera Seer", Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let rites = card(&mut s, P0, "Village Rites", Zone::Hand);
    let mut r = s.build();
    let [first, second] = raise(&mut r, alarm);
    r.activate(seer, 0).pay_with(&[first]).resolve();
    assert!(settled(&r), "{:?}", r.state().waiting_for);
    assert!(!on_battlefield(&r, first) && on_battlefield(&r, second));
    r.cast(rites).sacrifice_with(&[second]).resolve();
    assert!(settled(&r), "{:?}", r.state().waiting_for);
    assert!(!on_battlefield(&r, second));
    assert_eq!(hand_size(&r, P0), 2);
    assert!(on_battlefield(&r, master) && on_battlefield(&r, seer));
}

// T12. CR 605.3a: a mana ability activated while P0's trigger resolves has its
// own cost, which that trigger isn't causing.
#[test]
fn a_mana_ability_during_your_trigger_may_sacrifice_a_creature_token() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let brass_man = card(&mut s, P0, "Brass Man", Zone::Battlefield);
    let altar = card(&mut s, P0, "Ashnod's Altar", Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    lands(&mut s, P0, ManaColor::Black, 1);
    let mut r = s.build();
    let [token, other] = raise(&mut r, alarm);
    attack(&mut r, &[brass_man], P1);
    let at_offer = |r: &GameRunner| {
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        )
    };
    drive(&mut r, Offers::Refuse, at_offer);
    assert_eq!(r.state().phase, Phase::Upkeep);
    assert!(r.state().objects[&brass_man].tapped);
    assert!(
        matches!(
            r.state()
                .resolving_stack_entry
                .as_ref()
                .map(|entry| &entry.kind),
            Some(StackEntryKind::TriggeredAbility { .. })
        ),
        "the trigger is still resolving"
    );

    r.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate Ashnod's Altar");
    exact(&cost_list(&r), &[master, brass_man, token, other]);
    select(&mut r, &[token]);
    assert!(!on_battlefield(&r, token));
    assert!(at_offer(&r), "{:?}", r.state().waiting_for);
    decide(&mut r, true);
    finish(&mut r);
    assert!(!r.state().objects[&brass_man].tapped);
}

// T13a. CR 701.21a + CR 609.3: P0's own trigger still takes a nontoken creature.
#[test]
fn your_executioner_takes_a_nontoken_creature() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let executioner = card(&mut s, P0, "Merciless Executioner", Zone::Hand);
    let mut r = s.build();
    let soldiers = raise(&mut r, alarm);
    r.cast(executioner).commit();
    to_sacrifice(&mut r, P0);
    exact(&sacrifice_list(&r, P0), &[executioner, master, bears]);
    select(&mut r, &[bears]);
    finish(&mut r);
    assert_eq!(zone(&r, bears), Zone::Graveyard);
    assert!(soldiers.iter().all(|&id| on_battlefield(&r, id)));
}

// T13b. CR 118.12a: a spell's "unless" isn't a triggered ability's.
#[test]
fn your_read_the_runes_accepts_a_creature_token() {
    let mut s = table();
    card(&mut s, P0, MASTER, Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let runes = card(&mut s, P0, "Read the Runes", Zone::Hand);
    let held = card(&mut s, P0, "Island", Zone::Hand);
    let mut r = s.build();
    let [token, other] = raise(&mut r, alarm);
    r.cast(runes).x(1).commit();
    drive(&mut r, Offers::Refuse, |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        )
    });
    pay_unless(&mut r, true);
    assert!(unless_sacrifice_list(&r, P0).contains(&token));
    select(&mut r, &[token]);
    finish(&mut r);
    assert!(!on_battlefield(&r, token) && on_battlefield(&r, other));
    assert_eq!(zone(&r, held), Zone::Hand);
    assert_eq!(hand_size(&r, P0), 2, "one card drawn, none discarded");
}

// T14. CR 702.82a + CR 614.1c: devour is the entering creature's own static
// ability. The trigger that put it onto the battlefield isn't the cause.
#[test]
fn devour_during_your_trigger_may_eat_creature_tokens() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let ilharg = card(&mut s, P0, "Ilharg, the Raze-Boar", Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let executioner = card(&mut s, P0, "Merciless Executioner", Zone::Hand);
    let elder = card(&mut s, P0, "Thunder-Thrash Elder", Zone::Hand);
    let mut r = s.build();
    let soldiers = raise(&mut r, alarm);

    // The same board does protect the tokens from a trigger that is the cause.
    r.cast(executioner).commit();
    to_sacrifice(&mut r, P0);
    exact(&sacrifice_list(&r, P0), &[executioner, master, ilharg]);
    select(&mut r, &[executioner]);
    finish(&mut r);

    attack(&mut r, &[ilharg], P1);
    drive(&mut r, Offers::Accept, |r| {
        matches!(r.state().waiting_for, WaitingFor::EffectZoneChoice { .. })
    });
    let edible = sacrifice_list(&r, P0);
    assert!(
        soldiers.iter().all(|id| edible.contains(id)),
        "{soldiers:?} in {edible:?}"
    );
    select(&mut r, &soldiers);
    drive(&mut r, Offers::Refuse, |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::EntryAttackTargetChoice { .. }
        )
    });
    r.act(GameAction::ChooseEntryAttackTarget {
        target: AttackTarget::Player(P1),
    })
    .expect("the Elder attacks P1");
    finish(&mut r);
    assert!(on_battlefield(&r, elder));
    assert!(!soldiers.iter().any(|&id| on_battlefield(&r, id)));
    assert_eq!(
        r.state().objects[&elder]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&6)
    );
}

// T16. CR 603.7a + CR 609.3: declining Ashling's cost leaves an instruction
// that can't sacrifice the token.
#[test]
fn declining_ashlings_cost_keeps_the_token_beside_the_master() {
    for with_master in [true, false] {
        let mut s = table();
        if with_master {
            card(&mut s, P0, MASTER, Zone::Battlefield);
        }
        card(&mut s, P0, "Ashling, the Limitless", Zone::Battlefield);
        let seer = card(&mut s, P0, "Viscera Seer", Zone::Battlefield);
        let elemental = card(&mut s, P0, "Fire Elemental", Zone::Battlefield);
        let mut r = s.build();
        r.activate(seer, 0).pay_with(&[elemental]).resolve();
        finish(&mut r);
        assert_eq!(zone(&r, elemental), Zone::Graveyard);
        let made = tokens(&r, P0, "Fire Elemental");
        assert_eq!(made.len(), 1, "Ashling copied the sacrificed Elemental");
        drive(&mut r, Offers::Refuse, |r| {
            matches!(
                r.state().waiting_for,
                WaitingFor::UnlessPayment { player: P0, .. }
            )
        });
        assert_eq!((r.state().active_player, r.state().phase), (P0, Phase::End));
        pay_unless(&mut r, false);
        finish(&mut r);
        assert_eq!(on_battlefield(&r, made[0]), with_master);
    }
}

// T18. CR 109.5 + CR 118.12a: P1's "unless" isn't P0's trigger, so P0 may pay
// it with a token.
#[test]
fn an_opponents_unless_cost_still_accepts_your_creature_token() {
    let mut s = table();
    let master = card(&mut s, P0, MASTER, Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let viper = card(&mut s, P1, "Rottenmouth Viper", Zone::Battlefield);
    let bears = card(&mut s, P2, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();
    let [token, other] = raise(&mut r, alarm);
    main_of(&mut r, P1);
    attack(&mut r, &[viper], P2);

    let (mut asked, mut offered) = (Vec::new(), Vec::new());
    loop {
        drive(&mut r, Offers::Refuse, |r| {
            settled(r)
                || matches!(
                    r.state().waiting_for,
                    WaitingFor::UnlessPayment { .. }
                        | WaitingFor::UnlessPaymentChooseCost { .. }
                        | WaitingFor::WardSacrificeChoice { .. }
                )
        });
        match r.state().waiting_for.clone() {
            WaitingFor::UnlessPayment { player, .. } => {
                asked.push(player);
                pay_unless(&mut r, player == P0);
            }
            WaitingFor::UnlessPaymentChooseCost { player, .. } => {
                asked.push(player);
                let choice = if player == P0 {
                    UnlessCostBranch::Pay { index: 0 }
                } else {
                    UnlessCostBranch::Decline
                };
                r.act(GameAction::ChooseUnlessCostBranch { choice })
                    .expect("answer the unless cost");
            }
            WaitingFor::WardSacrificeChoice { .. } => {
                offered = unless_sacrifice_list(&r, P0);
                select(&mut r, &[token]);
            }
            _ => break,
        }
    }
    assert_eq!(asked, [P2, P0], "one payment each, in turn order");
    exact(&offered, &[master, token, other]);
    assert!(!on_battlefield(&r, token));
    assert!([master, other, bears]
        .iter()
        .all(|&id| on_battlefield(&r, id)));
    assert_eq!(r.state().phase, Phase::DeclareAttackers);
    assert_eq!((r.life(P0), r.life(P2)), (20, 16));
}
