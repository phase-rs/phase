use engine::ai_support::candidate_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{FreeEntry, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, HighBid, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::{Phase, TurnDirection};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const AUCTION: &str = "Each player may bid life for control of target creature. You start the bidding with a bid of 0. In turn order, each player may top the high bid. The bidding ends if the high bid stands. The high bidder loses life equal to the high bid and gains control of the creature. (This effect lasts indefinitely.)";
const REWARD: &str = "Each player may bid life. You start the bidding with a bid of any number. In turn order, each player may top the high bid. The bidding ends if the high bid stands. The high bidder loses life equal to the high bid and draws four cards.";
const CONTEST: &str = "You and target spell's controller bid life. You start the bidding with a bid of 1. In turn order, each player may top the high bid. The bidding ends if the high bid stands. The high bidder loses life equal to the high bid. If you win the bidding, counter that spell.";
const IMP: &str = "Flying\nWhenever this creature deals combat damage to a creature, destroy that creature.\nDredge 5 (If you would draw a card, you may mill five cards instead. If you do, return this card from your graveyard to your hand.)";
const COPY: &str = "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const THEFT: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";
const MARALEN: &str = "Players can't draw cards.\nAt the beginning of each player's draw step, that player loses 3 life, searches their library for a card, puts it into their hand, then shuffles.";
const SPIRIT: &str = "Each player can't draw more than one card each turn.";
const INSIGHT: &str = "If you would draw a card except the first one you draw in each of your draw steps, draw two cards instead.";
const REFLECTION: &str = "If you would draw a card, draw two cards instead.";
const THIEF: &str = "Flash\nIf an opponent would draw a card except the first one they draw in each of their draw steps, instead that player skips that draw and you draw a card.";
const ANGEL: &str = "Flying\nYou can't lose the game and your opponents can't win the game.";
const MANIAC: &str =
    "If you would draw a card while your library has no cards in it, you win the game instead.";
const BLOODLETTER: &str = "Flying\nIf an opponent would lose life during your turn, they lose twice that much life instead. (Damage causes loss of life.)";
const WORDS: &str = "{1}: The next time you would draw a card this turn, you gain 5 life instead.";
const WIND: &str = "Target player's life total becomes 20.";
const REVITALIZE: &str = "You gain 3 life.\nDraw a card.";

fn table(n: u8) -> GameScenario {
    let mut s = GameScenario::new_n_player(n, 4131);
    s.at_phase(Phase::PreCombatMain);
    for seat in 0..n {
        s.with_library_top(PlayerId(seat), &["Forest"; 12]);
    }
    s
}

fn bid(r: &mut GameRunner, seat: PlayerId, amount: Option<u32>) -> Vec<GameEvent> {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::AuctionBid { player, .. } if player == seat),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::SubmitBid { amount }).unwrap().events
}

fn reload(r: &mut GameRunner) {
    let encoded = serde_json::to_vec(r.state()).unwrap();
    *r = GameRunner::from_state(serde_json::from_slice(&encoded).unwrap());
}

fn concede(r: &mut GameRunner, player_id: PlayerId) {
    r.act(GameAction::Concede { player_id }).unwrap();
}

fn settled(r: &GameRunner) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert!(r.state().active_ability_continuation().is_none());
}

fn auction(n: u8, dir: TurnDirection) -> (GameRunner, ObjectId) {
    let mut s = table(n);
    let bear = s
        .add_creature_from_oracle(P1, "Grizzly Bears", 2, 2, "")
        .id();
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Illicit Auction", false, AUCTION)
        .id();
    let mut r = s.build();
    r.state_mut().turn_direction = dir;
    r.cast(spell).target_object(bear).commit();
    assert_eq!(
        r.state()
            .stack
            .last()
            .unwrap()
            .ability()
            .unwrap()
            .targets
            .len(),
        1
    );
    r.resolve_top();
    (r, bear)
}

#[test]
fn illicit_auction_rejects_a_noncreature_permanent() {
    let mut s = table(2);
    let land = s.add_land(P1, "Forest").id();
    // Two legal choices keep the engine from selecting the only creature automatically.
    s.add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "");
    let bear = s
        .add_creature_from_oracle(P1, "Grizzly Bears", 2, 2, "")
        .id();
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Illicit Auction", false, AUCTION)
        .id();
    let mut r = s.build();
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id: r.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let WaitingFor::TargetSelection { target_slots, .. } = &r.state().waiting_for else {
        panic!("expected a creature target");
    };
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(bear)));
    assert!(r
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(land)),
        })
        .is_err());
}

#[test]
fn departed_creature_leaves_only_the_winners_life_loss() {
    let (mut r, bear) = auction(3, TurnDirection::Normal);
    bid(&mut r, P1, None);
    bid(&mut r, P2, Some(3));
    concede(&mut r, P1);
    let events = bid(&mut r, P0, None);
    payoff_finished(&r);
    assert_eq!(r.life(P2), 17);
    assert!(!events.iter().any(|event| matches!(event,
        GameEvent::ControllerChanged { object_id, .. } if *object_id == bear)));
    assert!(r.state().transient_continuous_effects.is_empty());
}

#[test]
fn zero_stands_and_control_survives_the_turn() {
    let (mut r, bear) = auction(3, TurnDirection::Normal);
    bid(&mut r, P1, None);
    bid(&mut r, P2, None);
    settled(&r);
    assert_eq!(r.life(P0), 20);
    assert_eq!(r.state().objects[&bear].controller, P0);
    r.advance_to_phase(Phase::PostCombatMain);
    r.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(r.state().active_player, P1);
    assert_eq!(r.state().objects[&bear].controller, P0);
}

#[test]
fn every_raise_reopens_bidding_in_turn_order() {
    let (mut r, bear) = auction(3, TurnDirection::Reversed);
    bid(&mut r, P2, None);
    bid(&mut r, P1, Some(3));
    for amount in [Some(2), Some(3)] {
        assert!(r.act(GameAction::SubmitBid { amount }).is_err());
    }
    bid(&mut r, P0, None);
    bid(&mut r, P2, Some(5));
    bid(&mut r, P1, None);
    bid(&mut r, P0, None);
    settled(&r);
    assert_eq!((r.life(P0), r.life(P1), r.life(P2)), (20, 20, 15));
    assert_eq!(r.state().objects[&bear].controller, P2);
}

fn reward(n: u8, imp: Option<PlayerId>) -> GameRunner {
    let mut s = table(n);
    if let Some(p) = imp {
        s.add_creature_to_graveyard(p, "Stinkweed Imp", 1, 2)
            .from_oracle_text(IMP);
    }
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    r.resolve_top();
    r
}

#[test]
fn above_life_is_loss_after_bidding_and_before_four_draws() {
    for amount in [21, i32::MAX as u32 + 1, u32::MAX] {
        for winner in [P0, P1] {
            let mut r = reward(3, None);
            assert!(r.act(GameAction::SubmitBid { amount: None }).is_err());
            bid(&mut r, P0, Some(if winner == P0 { amount } else { 0 }));
            if winner == P1 {
                bid(&mut r, P1, Some(amount));
            }
            let WaitingFor::AuctionBid { raise, .. } = &r.state().waiting_for else {
                panic!()
            };
            assert_eq!(
                *raise,
                amount
                    .checked_add(1)
                    .map(|min| FreeEntry::Number { min, max: u32::MAX })
            );
            if amount == u32::MAX {
                assert!(r
                    .act(GameAction::SubmitBid {
                        amount: Some(amount)
                    })
                    .is_err());
                assert_eq!(candidate_actions(r.state()).len(), 1);
            }
            let mut events = vec![];
            for p in if winner == P0 { [P1, P2] } else { [P2, P0] } {
                events = bid(&mut r, p, None);
            }
            let mut payoff = events.iter().filter(|e| matches!(e,
                GameEvent::LifeChanged { player_id, amount, .. } if *player_id == winner && *amount < 0
            ) || matches!(e, GameEvent::CardDrawn { player_id, .. } if *player_id == winner));
            assert!(matches!(payoff.next(), Some(GameEvent::LifeChanged { .. })));
            assert_eq!(
                payoff
                    .filter(|e| matches!(e, GameEvent::CardDrawn { .. }))
                    .count(),
                4
            );
            let p = r.state().players.iter().find(|p| p.id == winner).unwrap();
            assert_eq!(p.life_lost_this_turn, amount);
            assert!(p.is_eliminated);
        }
    }
}

#[test]
fn saving_during_bidding_and_dredge_preserves_remaining_draws() {
    let mut r = reward(2, Some(P1));
    bid(&mut r, P0, Some(1));
    reload(&mut r);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AuctionBid {
            high: Some(HighBid {
                bidder: P0,
                amount: 1
            }),
            ..
        }
    ));
    bid(&mut r, P1, Some(3));
    bid(&mut r, P0, None);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    reload(&mut r);
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    settled(&r);
    let p = &r.state().players[1];
    assert_eq!(p.hand.len(), 4);
    assert_eq!(p.library.len(), 4);
    assert_eq!(p.life, 17);
    assert!(p
        .hand
        .iter()
        .any(|id| r.state().objects[id].name == "Stinkweed Imp"));
}

fn departure_into_dredge() -> GameRunner {
    let mut r = reward(4, Some(P1));
    bid(&mut r, P0, Some(1));
    bid(&mut r, P1, Some(3));
    bid(&mut r, P2, None);
    bid(&mut r, P3, None);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AuctionBid { player: P0, .. }
    ));
    concede(&mut r, P0);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(r.life(P1), 17);
    r
}

fn payoff_finished(r: &GameRunner) {
    settled(r);
    assert!(r.state().pending_replacement.is_none());
    assert!(r.state().active_multi_draw_frame().is_none());
    assert!(r.state().resolving_stack_entry.is_none());
    assert!(r.state().stack.is_empty());
}

#[test]
fn last_challenger_leaving_preserves_dredge_and_three_more_draws() {
    let mut r = departure_into_dredge();
    let events = r
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap()
        .events;
    payoff_finished(&r);
    let winner = &r.state().players[1];
    assert_eq!(winner.hand.len(), 4);
    assert_eq!(winner.library.len(), 4);
    assert!(winner
        .hand
        .iter()
        .any(|id| r.state().objects[id].name == "Stinkweed Imp"));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::CardDrawn { player_id: P1, .. }))
            .count(),
        3
    );
}

#[test]
fn winner_leaving_during_dredge_retires_the_draw_sequence() {
    let mut r = departure_into_dredge();
    concede(&mut r, P1);
    payoff_finished(&r);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P2 | P3 }
    ));
    for p in r.state().players.iter().skip(2) {
        assert!(p.hand.is_empty());
        assert_eq!(p.library.len(), 12);
    }
}

#[test]
fn departed_substitute_or_elector_reopens_the_opening_election() {
    for leaving in [P2, P1] {
        let mut r = reward(4, None);
        concede(&mut r, P0);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ChooseFromZoneOpponentChooser {
                player: P1,
                suspended_auction: Some(_),
                ..
            }
        ));
        if leaving == P2 {
            r.act(GameAction::ChooseZoneOpponentChooser { opponent: P2 })
                .unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::AuctionBid {
                    player: P2,
                    high: None,
                    ..
                }
            ));
        }
        concede(&mut r, leaving);
        let elector = if leaving == P2 { P1 } else { P2 };
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ChooseFromZoneOpponentChooser { player, candidates, suspended_auction: Some(_), .. }
            if *player == elector && candidates.len() == 2 && candidates.contains(&elector) && candidates.contains(&P3))
        );
        r.act(GameAction::ChooseZoneOpponentChooser { opponent: P3 })
            .unwrap();
        bid(&mut r, P3, Some(4));
        bid(&mut r, elector, Some(5));
        bid(&mut r, P3, None);
        payoff_finished(&r);
        assert_eq!(r.life(elector), 15);
        assert_eq!(r.state().players[elector.0 as usize].hand.len(), 4);
    }
}

#[test]
fn departures_prune_only_outstanding_challengers_and_can_finish() {
    let (mut r, bear) = auction(4, TurnDirection::Normal);
    concede(&mut r, P3);
    bid(&mut r, P1, None);
    concede(&mut r, P2);
    settled(&r);
    assert_eq!(r.state().objects[&bear].controller, P0);
    let mut r = reward(4, None);
    bid(&mut r, P0, Some(2));
    concede(&mut r, P1);
    bid(&mut r, P2, None);
    bid(&mut r, P3, None);
    settled(&r);
    assert_eq!(r.life(P0), 18);
}

#[test]
fn departed_high_bid_stands_until_topped_without_feeding_notion_thief() {
    for raise in [None, Some(6)] {
        let mut s = table(3);
        s.add_creature_from_oracle(P0, "Notion Thief", 3, 1, THIEF);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
            .id();
        let mut r = s.build();
        r.cast(spell).commit();
        r.resolve_top();
        bid(&mut r, P0, Some(2));
        bid(&mut r, P1, Some(5));
        concede(&mut r, P1);
        assert!(r.act(GameAction::SubmitBid { amount: Some(5) }).is_err());
        assert!(!ai_offers_a_raise(&r), "the Thief would draw P2's cards");
        bid(&mut r, P2, raise);
        let events = bid(&mut r, P0, None);
        payoff_finished(&r);
        assert_eq!(r.state().players[1].life_lost_this_turn, 0);
        assert!(!events.iter().any(|e| matches!(
            e,
            GameEvent::LifeChanged { player_id: P1, .. }
                | GameEvent::CardDrawn { player_id: P1, .. }
        )));
        assert_eq!(
            r.state().players[0].hand.len(),
            if raise.is_some() { 4 } else { 0 }
        );
        assert!(r.state().players[2].hand.is_empty());
        assert_eq!(r.life(P2), if raise.is_some() { 14 } else { 20 });
        assert_eq!(r.life(P0), 20);
    }
}

#[test]
fn substitute_chooses_for_departed_opener_without_becoming_bidder() {
    let mut r = reward(3, None);
    concede(&mut r, P0);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::ChooseFromZoneOpponentChooser { player: P1, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseZoneOpponentChooser { opponent: P2 })
        .unwrap();
    // P2 names P0's bid here, so opening high would only raise its own price.
    assert_eq!(ai_bids(&r), [Some(0)]);
    bid(&mut r, P2, Some(4));
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AuctionBid {
            high: Some(HighBid {
                bidder: P0,
                amount: 4
            }),
            ..
        }
    ));
    bid(&mut r, P1, None);
    bid(&mut r, P2, None);
    settled(&r);
    assert_eq!(r.life(P2), 20);
    assert!(r.state().players[2].hand.is_empty());
}

fn priority(r: &mut GameRunner, p: PlayerId) {
    for _ in 0..4 {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == p) {
            return;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    panic!("priority never reached {p:?}");
}

fn commandeer(r: &mut GameRunner, theft: ObjectId, spell: ObjectId) {
    priority(r, P2);
    r.cast(theft).target_object(spell).commit();
    r.resolve_top();
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P2, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert_eq!(r.state().objects[&spell].controller, P2);
}

#[test]
fn unanswered_opening_returns_to_the_caster_when_the_thief_leaves() {
    let mut s = table(3);
    let reward = s
        .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
        .id();
    let theft = s
        .add_spell_to_hand_from_oracle(P2, "Commandeer", true, THEFT)
        .id();
    let mut r = s.build();
    r.cast(reward).commit();
    commandeer(&mut r, theft, reward);
    r.resolve_top();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AuctionBid {
            player: P2,
            high: None,
            ..
        }
    ));
    concede(&mut r, P2);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AuctionBid {
            player: P0,
            controller: P0,
            high: None,
            ..
        }
    ));
    bid(&mut r, P0, Some(3));
    bid(&mut r, P1, None);
    payoff_finished(&r);
    assert_eq!(r.life(P0), 17);
    assert_eq!(r.state().players[0].hand.len(), 4);
}

#[test]
fn contest_uses_the_restored_controller_without_moving_the_standing_bid() {
    for raise in [false, true] {
        let mut s = table(3);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Revitalize", true, REVITALIZE)
            .id();
        let contest = s
            .add_spell_to_hand_from_oracle(P0, "Mages' Contest", true, CONTEST)
            .id();
        let theft = s
            .add_spell_to_hand_from_oracle(P2, "Commandeer", true, THEFT)
            .id();
        let mut r = s.build();
        r.cast(spell).commit();
        r.cast(contest).target_object(spell).commit();
        commandeer(&mut r, theft, contest);
        r.resolve_top();
        if raise {
            bid(&mut r, P0, Some(2));
        }
        concede(&mut r, P2);
        if !raise {
            bid(&mut r, P0, None);
        }
        settled(&r);
        assert_eq!(r.life(P0), if raise { 18 } else { 20 });
        assert_eq!(
            r.state().objects[&spell].zone,
            if raise { Zone::Graveyard } else { Zone::Stack }
        );
    }
}

fn contest(caster: PlayerId, steal: bool) -> (GameRunner, ObjectId) {
    let mut s = table(3);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Revitalize", true, REVITALIZE)
        .id();
    let contest = s
        .add_spell_to_hand_from_oracle(caster, "Mages' Contest", true, CONTEST)
        .id();
    let theft = s
        .add_spell_to_hand_from_oracle(P2, "Commandeer", true, THEFT)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    priority(&mut r, caster);
    r.cast(contest).target_object(spell).commit();
    assert_eq!(
        r.state()
            .stack
            .last()
            .unwrap()
            .ability()
            .unwrap()
            .targets
            .len(),
        1
    );
    if steal {
        commandeer(&mut r, theft, spell);
    }
    r.resolve_top();
    (r, spell)
}

#[test]
fn only_a_controller_win_counters_even_off_turn_or_on_own_spell() {
    for (caster, steal) in [(P0, false), (P1, false), (P1, true)] {
        let (mut r, spell) = contest(caster, steal);
        if caster != P0 {
            bid(&mut r, if steal { P2 } else { P0 }, None);
        }
        settled(&r);
        assert_eq!(r.life(caster), 19);
        assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    }
    for steal in [false, true] {
        let (mut r, spell) = contest(P1, steal);
        let bidder = if steal { P2 } else { P0 };
        bid(&mut r, bidder, Some(2));
        bid(&mut r, P1, None);
        settled(&r);
        assert_eq!(r.life(bidder), 18);
        assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    }
}

#[test]
fn departed_winning_controller_still_counters() {
    let (mut r, spell) = contest(P1, false);
    concede(&mut r, P1);
    bid(&mut r, P0, None);
    settled(&r);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
}

#[test]
fn copy_and_original_have_separate_openings_and_payoffs() {
    let mut s = table(2);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
        .id();
    let copy = s
        .add_spell_to_hand_from_oracle(P0, "Twincast", true, COPY)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    r.cast(copy).target_object(spell).commit();
    // The copy replaces Twincast on the stack without decreasing its depth.
    r.pass_holding_team().unwrap();
    r.pass_holding_team().unwrap();
    assert_eq!(r.state().stack.len(), 2, "{:?}", r.state().waiting_for);
    for amount in [6, 2] {
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::AuctionBid { high: None, .. }
        ));
        bid(&mut r, P0, Some(amount));
        bid(&mut r, P1, None);
        settled(&r);
        assert_eq!(
            r.state().players[0].life_lost_this_turn,
            if amount == 6 { 6 } else { 8 }
        );
    }
    assert_eq!(r.state().players[0].hand.len(), 8);
}

#[test]
fn ai_bids_only_for_a_surviving_prize() {
    let (mut creature, _) = auction(3, TurnDirection::Normal);
    bid(&mut creature, P1, None);
    let (spell, _) = contest(P1, true);
    for (mut r, owner) in [(creature, P1), (spell, P0)] {
        for present in [true, false] {
            if !present {
                concede(&mut r, owner);
            }
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::AuctionBid {
                    player: P2,
                    high: Some(_),
                    ..
                }
            ));
            let actions = candidate_actions(r.state());
            assert_eq!(actions.len(), if present { 2 } else { 1 });
            assert!(actions
                .iter()
                .any(|c| c.action == GameAction::SubmitBid { amount: None }));
            assert_eq!(
                actions
                    .iter()
                    .any(|c| matches!(c.action, GameAction::SubmitBid { amount: Some(_) })),
                present
            );
        }
    }
}

#[test]
fn ai_does_not_bid_for_a_creature_it_cannot_keep() {
    const SHADOW: &str = "This creature gets -X/-X, where X is your life total.";
    let shadow = ("Death's Shadow", 13, SHADOW, false);
    let hound = ("Isamaru, Hound of Konda", 2, "", false);
    for ((name, size, text, owns_one), life, raises) in [
        // Under P1's control it would be 0/0 or smaller.
        (shadow, 20, false),
        (shadow, 10, true),
        (hound, 20, true),
        // The legend rule would take one of the two.
        (("Isamaru, Hound of Konda", 2, "", true), 20, false),
    ] {
        let mut s = table(3);
        s.with_life(P1, life);
        s.with_life(P2, 12);
        let mut add = |seat| {
            let mut card = s.add_creature_from_oracle(seat, name, size, size, text);
            if size == 2 {
                card.as_legendary();
            }
            card.id()
        };
        let prize = add(P2);
        if owns_one {
            add(P1);
        }
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Illicit Auction", false, AUCTION)
            .id();
        let mut r = s.build();
        r.cast(spell).target_object(prize).commit();
        r.resolve_top();
        assert_eq!(ai_offers_a_raise(&r), raises, "{name} {life} {owns_one}");
        if name == shadow.0 {
            bid(&mut r, P1, Some(1));
            bid(&mut r, P2, None);
            bid(&mut r, P0, None);
            let zone = r.state().objects[&prize].zone;
            assert_eq!(zone == Zone::Battlefield, raises);
        }
    }
}

#[test]
fn ai_counts_a_shared_library_before_bidding_for_draws() {
    for (cards, bids) in [(3, 1), (4, 2)] {
        let mut s = GameScenario::new_with_format(FormatConfig::dandan(), 2, 4131);
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P0, &["Forest"; 4][..cards]);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
            .id();
        let mut r = s.build();
        r.cast(spell).commit();
        r.resolve_top();
        bid(&mut r, P0, Some(0));
        assert!(r.state().players[1].library.is_empty());
        assert_eq!(r.state().library_of(P1).len(), cards);
        assert_eq!(candidate_actions(r.state()).len(), bids, "{cards} cards");
    }
}

fn ai_bids(r: &GameRunner) -> Vec<Option<u32>> {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AuctionBid { .. }
    ));
    candidate_actions(r.state())
        .iter()
        .map(|c| match c.action {
            GameAction::SubmitBid { amount } => amount,
            _ => panic!("{:?}", c.action),
        })
        .collect()
}

fn ai_offers_a_raise(r: &GameRunner) -> bool {
    ai_bids(r).iter().flatten().any(|&n| n > 0)
}

#[test]
fn ai_does_not_bid_for_what_declining_leaves_it() {
    // The high bidder is gone, so the creature stays with P1 unless another player wins.
    let (mut r, _) = auction(3, TurnDirection::Normal);
    assert!(ai_offers_a_raise(&r));
    concede(&mut r, P0);
    assert!(!ai_offers_a_raise(&r));
    bid(&mut r, P1, None);
    assert!(ai_offers_a_raise(&r));

    // Teammates share their life total, so topping each other's bid only costs life.
    for (name, text) in [("Pain's Reward", REWARD), ("Illicit Auction", AUCTION)] {
        let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 4131);
        s.at_phase(Phase::PreCombatMain);
        for seat in 0..4 {
            s.with_library_top(PlayerId(seat), &["Forest"; 12]);
        }
        let bear = s
            .add_creature_from_oracle(P2, "Grizzly Bears", 2, 2, "")
            .id();
        let spell = s.add_spell_to_hand_from_oracle(P0, name, false, text).id();
        let mut r = s.build();
        let cast = r.cast(spell);
        if text == AUCTION {
            cast.target_object(bear).commit();
        } else {
            cast.commit();
        }
        r.resolve_top();
        if text == REWARD {
            bid(&mut r, P0, Some(0));
        }
        for (seat, raises) in [(P1, false), (P2, true)] {
            assert_eq!(ai_offers_a_raise(&r), raises, "{name} {seat:?}");
            bid(&mut r, seat, None);
        }
    }
}

type Permanents = &'static [(&'static str, &'static str)];

// Pain's Reward cast by P0, who has `cards` left, with `permanents` under P0's control.
fn short_library_reward(mut s: GameScenario, cards: usize, permanents: Permanents) -> GameRunner {
    s.at_phase(Phase::PreCombatMain);
    s.with_library_top(P0, &["Forest"; 8][..cards]);
    s.with_library_top(P1, &["Forest"; 8]);
    for (name, text) in permanents {
        s.add_enchantment_from_oracle(P0, name, text);
    }
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    r.resolve_top();
    r
}

#[test]
fn ai_raises_a_teammate_whose_draws_would_lose_the_game() {
    let insight: Permanents = &[("Teferi's Ageless Insight", INSIGHT)];
    let reflections: Permanents = &[("Thought Reflection", REFLECTION); 2];
    let spirit: Permanents = &[("Spirit of the Labyrinth", SPIRIT)];
    let cases: [(Permanents, usize, u32, Vec<Option<u32>>); 7] = [
        (&[], 3, 0, vec![None, Some(8)]),
        (&[], 4, 0, vec![None]),
        (insight, 7, 0, vec![None, Some(8)]),
        (insight, 8, 0, vec![None]),
        // P0 has to order its doublers, so P1 can't count on those draws.
        (reflections, 8, 0, vec![None, Some(8)]),
        // P1 can't draw again this turn, so winning costs it only the life.
        (spirit, 0, 1, vec![None, Some(1)]),
        (spirit, 1, 1, vec![None]),
    ];
    for (permanents, cards, drew, bids) in cases {
        let s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 4131);
        let mut r = short_library_reward(s, cards, permanents);
        r.state_mut().players[1].cards_drawn_this_turn = drew;
        bid(&mut r, P0, Some(0));
        assert_eq!(ai_bids(&r), bids, "{permanents:?} {cards}");
    }
}

#[test]
fn ai_bids_only_for_draws_it_can_make() {
    let cases: [(Permanents, usize, Vec<Option<u32>>); 8] = [
        (&[], 4, vec![Some(0), Some(8)]),
        (&[], 3, vec![Some(0)]),
        (&[("Maralen of the Mornsong", MARALEN)], 4, vec![Some(0)]),
        // One permitted draw, so three cards are enough.
        (
            &[("Spirit of the Labyrinth", SPIRIT)],
            3,
            vec![Some(0), Some(2)],
        ),
        (&[("Spirit of the Labyrinth", SPIRIT)], 0, vec![Some(0)]),
        // Twice as many draws need twice as many cards.
        (&[("Teferi's Ageless Insight", INSIGHT)], 7, vec![Some(0)]),
        (&[("Thought Reflection", REFLECTION); 2], 8, vec![Some(0)]),
        (
            &[("Teferi's Ageless Insight", INSIGHT)],
            8,
            vec![Some(0), Some(16)],
        ),
    ];
    for (permanents, cards, bids) in cases {
        let r = short_library_reward(GameScenario::new(), cards, permanents);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::AuctionBid {
                player: P0,
                high: None,
                ..
            }
        ));
        assert_eq!(ai_bids(&r), bids, "{permanents:?} {cards}");
    }
}

// Pain's Reward opened by P0 with a bid of 1. `cards` and `life` are by seat.
fn opened_reward<const N: usize>(
    creatures: &[(PlayerId, &str, &str)],
    cards: [usize; N],
    life: [i32; N],
) -> GameRunner {
    let mut s = GameScenario::new_n_player(N as u8, 4131);
    s.at_phase(Phase::PreCombatMain);
    for (seat, (cards, life)) in (0..).map(PlayerId).zip(cards.into_iter().zip(life)) {
        s.with_library_top(seat, &["Forest"; 8][..cards]);
        s.with_life(seat, life);
    }
    for (seat, name, text) in creatures {
        s.add_creature_from_oracle(*seat, name, 4, 4, text);
    }
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    r.resolve_top();
    bid(&mut r, P0, Some(1));
    r
}

fn won_by(r: &GameRunner, seat: PlayerId) -> bool {
    matches!(r.state().waiting_for, WaitingFor::GameOver { winner: Some(w), .. } if w == seat)
}

#[test]
fn ai_declines_when_the_standing_bid_already_gives_it_the_better_result() {
    let thief = (P1, "Notion Thief", THIEF);
    let angel = (P0, "Platinum Angel", ANGEL);
    for (creatures, cards, bids) in [
        (vec![], 8, vec![None, Some(8)]),
        // P0 would draw P1 the cards.
        (vec![thief], 8, vec![None]),
        // P0 would draw from an empty library and lose, unless it can't lose.
        (vec![], 3, vec![None]),
        (vec![angel], 3, vec![None, Some(8)]),
    ] {
        let mut r = opened_reward(&creatures, [cards, 8], [20, 20]);
        assert_eq!(ai_bids(&r), bids, "{creatures:?} {cards}");
        if bids == [None] {
            bid(&mut r, P1, None);
            let drew = !creatures.is_empty();
            assert_eq!(r.life(P1), 20);
            assert_eq!(r.state().players[1].hand.len(), if drew { 4 } else { 0 });
            assert_eq!(won_by(&r, P1), !drew);
        }
    }
}

#[test]
fn ai_counts_the_life_a_bid_costs_its_bidder() {
    let angel = (P0, "Platinum Angel", ANGEL);
    let bloodletter = (P0, "Bloodletter of Aclazotz", BLOODLETTER);
    for (creatures, life, bids) in [
        // P0's own bid would kill it, unless it can't lose.
        (vec![], [1, 20], vec![None]),
        (vec![angel], [1, 20], vec![None, Some(8)]),
        (vec![], [2, 20], vec![None, Some(8)]),
        (vec![], [20, 5], vec![None, Some(4)]),
        // P1 loses twice what it bids, and the cards are worth 8 life to it.
        (vec![bloodletter], [20, 20], vec![None, Some(4)]),
        // Here a bid of 4 would cost P1 its last 8 life.
        (vec![bloodletter], [20, 8], vec![None, Some(3)]),
        (vec![bloodletter], [20, 4], vec![None]),
    ] {
        let mut r = opened_reward(&creatures, [8, 8], life);
        assert_eq!(ai_bids(&r), bids, "{creatures:?} {life:?}");
        if life[0] == 1 && creatures.is_empty() {
            bid(&mut r, P1, None);
            assert!(won_by(&r, P1));
        } else if let ([(P0, "Bloodletter of Aclazotz", _)], Some(&most @ Some(paid))) =
            (creatures.as_slice(), bids.last())
        {
            bid(&mut r, P1, most);
            bid(&mut r, P0, None);
            assert_eq!(r.life(P1), life[1] - 2 * paid as i32);
            assert_eq!(r.state().players[1].hand.len(), 4);
        }
    }
}

const AVATAR: &str = "Serra Avatar's power and toughness are each equal to your life total.\n\
    When Serra Avatar is put into a graveyard from anywhere, shuffle it into its owner's library.";

// Serra Avatar is worth a million life to P1, who loses twice what it bids. Playing out every
// amount from the top would take half a million copies of the game.
#[test]
fn ai_finds_its_bid_without_playing_out_every_amount() {
    let mut s = table(2);
    s.with_life(P0, 1_000_000);
    s.with_life(P1, 1_000_000);
    s.add_creature_from_oracle(P0, "Bloodletter of Aclazotz", 2, 4, BLOODLETTER);
    let (mut r, avatar) = auctioned_avatar(s, 0);
    assert_eq!(ai_bids(&r), [None, Some(499_999)]);
    bid(&mut r, P1, Some(499_999));
    bid(&mut r, P0, None);
    assert_eq!(r.life(P1), 2);
    assert_eq!(r.state().objects[&avatar].controller, P1);
}

// Serra Avatar has 7 damage marked on it. A bid of 7 leaves P1 at 7 life and the Avatar dead, but
// after a bid of 9 P1 has 5 life, and Gavony Ironwright gives the Avatar 4 more toughness.
#[test]
fn ai_finds_a_bid_worth_making_above_one_that_is_not() {
    const IRONWRIGHT: &str = "Fateful hour — As long as you have 5 or less life, other creatures \
        you control get +1/+4.";
    for (paid, ends_in) in [
        (6, Zone::Battlefield),
        (7, Zone::Graveyard),
        (8, Zone::Graveyard),
        (9, Zone::Battlefield),
        (10, Zone::Battlefield),
        (11, Zone::Graveyard),
    ] {
        let auctioned = |owners_life| {
            let mut s = table(2);
            s.with_life(P0, owners_life);
            s.with_life(P1, 14);
            s.add_creature_from_oracle(P1, "Gavony Ironwright", 1, 4, IRONWRIGHT);
            auctioned_avatar(s, 7)
        };
        // Also when the Avatar is worth so much that not every amount is tried.
        assert_eq!(ai_bids(&auctioned(1_000_000).0), [None, Some(10)]);
        let (mut r, avatar) = auctioned(20);
        assert_eq!(ai_bids(&r), [None, Some(10)]);
        bid(&mut r, P1, Some(paid));
        bid(&mut r, P0, None);
        assert_eq!(r.life(P1), 14 - paid as i32);
        assert_eq!(r.state().objects[&avatar].zone, ends_in, "bid of {paid}");
    }
}

/// P0 has cast Illicit Auction for its own Serra Avatar, and P1 is the next to bid.
fn auctioned_avatar(mut s: GameScenario, damage: u32) -> (GameRunner, ObjectId) {
    let avatar = s
        .add_creature_from_oracle(P0, "Serra Avatar", 0, 0, AVATAR)
        .with_damage_marked(damage)
        .id();
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Illicit Auction", false, AUCTION)
        .id();
    let mut r = s.build();
    r.cast(spell).target_object(avatar).commit();
    r.resolve_top();
    (r, avatar)
}

// Words of Worship gives P1 5 life instead of its first draw, after it has paid for the bid. The
// other three cards are worth 6 life to it.
#[test]
fn ai_does_not_pay_more_for_a_prize_that_gives_life_back() {
    for (doubled, life, opening, bids) in [
        (true, 20, 1, vec![None, Some(3)]),
        (false, 20, 1, vec![None, Some(6)]),
        (false, 20, 6, vec![None]),
        // P1 loses more than it has, and is back above 0 before anything checks.
        (false, 3, 1, vec![None, Some(6)]),
        (true, 4, 1, vec![None, Some(3)]),
        (true, 2, 1, vec![None, Some(3)]),
        // One more would leave P1 at 0.
        (false, 1, 1, vec![None, Some(5)]),
        (true, 1, 1, vec![None, Some(2)]),
        (true, 1, 2, vec![None]),
    ] {
        let mut s = table(2);
        s.with_life(P1, life);
        if doubled {
            s.add_creature_from_oracle(P0, "Bloodletter of Aclazotz", 2, 4, BLOODLETTER);
        }
        let words = s
            .add_enchantment_from_oracle(P1, "Words of Worship", WORDS)
            .id();
        let mana = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
        s.with_mana_pool(P1, vec![mana]);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
            .id();
        let mut r = s.build();
        r.cast(spell).commit();
        r.act(GameAction::PassPriority).unwrap();
        r.act(GameAction::ActivateAbility {
            source_id: words,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        r.resolve_top();
        r.resolve_top();
        bid(&mut r, P0, Some(opening));
        assert_eq!(ai_bids(&r), bids, "{doubled} {life} {opening}");
        if let Some(&most @ Some(paid)) = bids.last() {
            bid(&mut r, P1, most);
            // What P1 has and would win stays the same, so it raises only once.
            let mut topped = GameRunner::from_state(r.state().clone());
            bid(&mut topped, P0, Some(paid + 1));
            assert_eq!(ai_bids(&topped), [None], "{doubled} {life} {paid}");
            bid(&mut r, P0, None);
            let lost = if doubled { 2 * paid } else { paid };
            assert_eq!(r.state().players[1].life_lost_this_turn, lost);
            assert_eq!(r.life(P1), life - lost as i32 + 5);
            assert_eq!(r.state().players[1].hand.len(), 3);
        }
    }
}

// The largest bid fills P1's count of life lost this turn. After Blessed Wind it has life to lose
// again, and the next bid is no freer for it.
#[test]
fn ai_counts_a_bid_after_the_largest_life_loss() {
    let mut s = table(2);
    s.add_creature_from_oracle(P1, "Platinum Angel", 4, 4, ANGEL);
    let rewards = [(); 2].map(|_| {
        s.add_spell_to_hand_from_oracle(P0, "Pain's Reward", false, REWARD)
            .id()
    });
    let wind = s
        .add_spell_to_hand_from_oracle(P0, "Blessed Wind", false, WIND)
        .id();
    let mut r = s.build();
    r.cast(rewards[0]).commit();
    r.resolve_top();
    bid(&mut r, P0, Some(1));
    bid(&mut r, P1, Some(u32::MAX));
    bid(&mut r, P0, None);
    r.cast(wind).target_player(P1).resolve();
    assert_eq!(r.life(P1), 20);
    assert_eq!(r.state().players[1].life_lost_this_turn, u32::MAX);
    r.cast(rewards[1]).commit();
    r.resolve_top();
    bid(&mut r, P0, Some(1));
    assert_eq!(ai_bids(&r), [None, Some(8)]);
}

// P0 would win the game by drawing, and P1 loses twice what it bids. P1 pays what the cards are
// worth to it while it can, and then the least that keeps it in the game.
#[test]
fn ai_pays_more_than_the_cards_are_worth_only_to_stay_in_the_game() {
    let creatures = [
        (P0, "Laboratory Maniac", MANIAC),
        (P0, "Bloodletter of Aclazotz", BLOODLETTER),
    ];
    let mut r = opened_reward(&creatures, [3, 8], [20, 20]);
    assert_eq!(ai_bids(&r), [None, Some(4)]);
    bid(&mut r, P1, Some(4));
    bid(&mut r, P0, Some(5));
    assert_eq!(ai_bids(&r), [None, Some(6)]);
    let mut declined = GameRunner::from_state(r.state().clone());
    bid(&mut declined, P1, None);
    assert!(won_by(&declined, P0));
    bid(&mut r, P1, Some(6));
    bid(&mut r, P0, None);
    assert_eq!(r.life(P1), 8);
    assert_eq!(r.state().players[1].hand.len(), 4);
}

#[test]
fn ai_keeps_the_creature_that_keeps_it_in_the_game() {
    for (life, poison) in [(0, 0), (20, 10)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_life(P1, life);
        // P0 can also bid any amount, and wins with P1's Angel.
        s.add_creature_from_oracle(P0, "Platinum Angel", 4, 4, ANGEL);
        let angel = s
            .add_creature_from_oracle(P1, "Platinum Angel", 4, 4, ANGEL)
            .id();
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Illicit Auction", false, AUCTION)
            .id();
        let mut r = s.build();
        r.state_mut().players[1].poison_counters = poison;
        r.cast(spell).target_object(angel).commit();
        r.resolve_top();
        assert_eq!(ai_bids(&r), [None, Some(u32::MAX)]);
        let mut declined = GameRunner::from_state(r.state().clone());
        bid(&mut declined, P1, None);
        assert!(won_by(&declined, P0));
        bid(&mut r, P1, Some(u32::MAX));
        assert_eq!(ai_bids(&r), [None]);
        bid(&mut r, P0, None);
        settled(&r);
        assert!(r.life(P1) <= 0);
        assert_eq!(r.state().objects[&angel].controller, P1);
    }
}

// P0 can only stay in the game with Platinum Angel, which leaves with its owner. So P1
// can't rely on it either.
#[test]
fn ai_stays_alive_when_its_new_creature_leaves_with_the_owner() {
    for (life, bids) in [(20, vec![None, Some(1)]), (1, vec![None])] {
        let mut s = table(3);
        s.with_life(P0, 0);
        s.with_life(P1, life);
        let angel = s
            .add_creature_from_oracle(P0, "Platinum Angel", 4, 4, ANGEL)
            .id();
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Illicit Auction", false, AUCTION)
            .id();
        let mut r = s.build();
        r.cast(spell).target_object(angel).commit();
        r.resolve_top();
        assert_eq!(ai_bids(&r), bids, "{life}");
        if let Some(&raise @ Some(_)) = bids.last() {
            bid(&mut r, P1, raise);
            bid(&mut r, P2, None);
            bid(&mut r, P0, None);
            assert!(r.state().players[0].is_eliminated);
            assert!(!r.state().players[1].is_eliminated);
            assert_eq!(r.life(P1), 19);
        }
    }
}

#[test]
fn ai_raises_for_a_draw_that_wins_the_game() {
    // P1 wins by drawing, before its life total matters. So would P0, but nobody can top
    // the highest bid there is.
    let maniacs = [P1, P0].map(|seat| (seat, "Laboratory Maniac", MANIAC));
    for (creatures, cards, life) in [
        (&maniacs[..1], 8, [20, 20]),
        (&maniacs[..1], 8, [20, 2]),
        (&maniacs[..], 0, [20, 2]),
        (&maniacs[..], 0, [2, 20]),
    ] {
        let mut r = opened_reward(creatures, [cards, 0], life);
        assert_eq!(
            ai_bids(&r),
            [None, Some(u32::MAX)],
            "{creatures:?} {life:?}"
        );
        bid(&mut r, P1, Some(u32::MAX));
        assert_eq!(ai_bids(&r), [None]);
        bid(&mut r, P0, None);
        assert!(won_by(&r, P1));
    }
    // P0 would win by drawing, so P1 has to take the draws.
    let maniac = [(P0, "Laboratory Maniac", MANIAC)];
    assert_eq!(
        ai_bids(&opened_reward(&maniac, [3, 8], [20, 2])),
        [None],
        "a raise costs P1 its last life"
    );
    let mut r = opened_reward(&maniac, [3, 8], [20, 20]);
    assert_eq!(ai_bids(&r), [None, Some(8)]);
    bid(&mut r, P1, None);
    assert!(won_by(&r, P0));
}

#[test]
fn ai_takes_the_highest_bid_when_it_costs_no_life() {
    const EMPERION: &str = "Your life total can't change.";
    let maniac = (P0, "Laboratory Maniac", MANIAC);
    let emperion = (P1, "Platinum Emperion", EMPERION);
    // With Laboratory Maniac, P0 would win with the draws and top any lower bid.
    for (creatures, cards) in [(vec![maniac, emperion], 0), (vec![emperion], 8)] {
        let mut r = opened_reward(&creatures, [cards, 8], [20, 20]);
        assert_eq!(ai_bids(&r), [None, Some(u32::MAX)], "{creatures:?}");
        bid(&mut r, P1, Some(u32::MAX));
        bid(&mut r, P0, None);
        settled(&r);
        assert_eq!(r.state().players[1].hand.len(), 4);
        assert_eq!(r.life(P1), 20);
    }
}

#[test]
fn ai_wins_the_game_rather_than_let_one_opponent_lose() {
    // P0's bid would cost it its last life, but P1 would still be in the game.
    let maniac = [(P2, "Laboratory Maniac", MANIAC)];
    let mut r = opened_reward(&maniac, [8, 8, 0], [1, 20, 20]);
    bid(&mut r, P1, None);
    let mut declined = GameRunner::from_state(r.state().clone());
    assert_eq!(ai_bids(&r), [None, Some(u32::MAX)]);
    bid(&mut declined, P2, None);
    assert!(declined.state().players[0].is_eliminated);
    assert!(!won_by(&declined, P2));
    bid(&mut r, P2, Some(u32::MAX));
    bid(&mut r, P0, None);
    bid(&mut r, P1, None);
    assert!(won_by(&r, P2));
}

#[test]
fn bounded_ai_bids_terminate_without_enumerating_the_domain() {
    // With stable valuations and life totals, each bidder jumps at most once.
    let mut r = reward(4, None);
    let mut raised = std::collections::HashSet::new();
    for _ in 0..16 {
        let WaitingFor::AuctionBid { player, high, .. } = r.state().waiting_for else {
            settled(&r);
            assert!(!raised.is_empty());
            return;
        };
        let actions = candidate_actions(r.state());
        assert!((1..=2).contains(&actions.len()));
        let amount = actions
            .iter()
            .filter_map(|c| match c.action {
                GameAction::SubmitBid { amount } => amount,
                _ => panic!(),
            })
            .max();
        if let Some(n) = amount {
            assert!(n < r.life(player) as u32);
            assert!(raised.insert(player));
        } else {
            assert!(high.is_some());
        }
        bid(&mut r, player, amount);
    }
    panic!("auction exceeded the round bound");
}

#[test]
fn only_the_three_turn_order_auctions_are_supported() {
    use engine::database::{mtgjson::AtomicCard, synthesis::build_oracle_face};
    use engine::game::coverage::card_face_coverage;
    const AUDIENCE: &str = r#"Yell "Who wants a souvenir?" and announce the name of a nonland card in your graveyard. Each player in an Un-game who can hear you may bid life. You start the bidding at 0. The high bidder loses life equal to the high bid. They copy the card and may cast the copy without paying its mana cost. If you didn't win the bid, you gain life equal to the high bid and create that many Treasure tokens."#;
    let mut supported = Vec::new();
    for (name, text, kind, mana, color, mv) in [
        (
            "Exit Through the Grift Shop",
            AUDIENCE,
            "Sorcery",
            "{2}{B}",
            "B",
            3,
        ),
        ("Illicit Auction", AUCTION, "Sorcery", "{3}{R}{R}", "R", 5),
        ("Pain's Reward", REWARD, "Sorcery", "{2}{B}", "B", 3),
        ("Mages' Contest", CONTEST, "Instant", "{1}{R}{R}", "R", 3),
    ] {
        let card: AtomicCard = serde_json::from_value(serde_json::json!({
            "name": name, "text": text, "types": [kind], "type": kind, "layout": "normal",
            "manaCost": mana, "manaValue": mv, "colors": [color], "colorIdentity": [color], "identifiers": {}
        }))
        .unwrap();
        let face = build_oracle_face(&card, None);
        let coverage = card_face_coverage(&face);
        if coverage.is_supported() {
            supported.push(name);
        } else {
            assert_eq!(name, "Exit Through the Grift Shop", "{:?}", coverage.gaps);
        }
    }
    assert_eq!(
        supported,
        ["Illicit Auction", "Pain's Reward", "Mages' Contest"]
    );
}

#[test]
fn human_interaction_accepts_non_ai_amounts_and_only_offers_valid_alternatives() {
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, submit_interaction,
    };
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::interaction::{
        InteractionChoiceId, InteractionOpportunityResponse, InteractionReasonCode,
        InteractionResponse, InteractionResponseSpec, InteractionSessionId, InteractionSubmission,
    };

    let mut r = reward(3, None);
    bind_interaction_authority(r.state_mut(), InteractionSessionId("life-auction".into())).unwrap();
    for (player, min, amount) in [(P0, 0, Some(37)), (P1, 38, None), (P2, 38, Some(u32::MAX))] {
        let filtered = filter_state_for_viewer(r.state(), player);
        let view = derive_viewer_interaction(r.state(), &filtered, player);
        let opportunity = &view.opportunities[0];
        let InteractionOpportunityResponse::Schema {
            spec:
                InteractionResponseSpec::Number {
                    min: lower, max, ..
                },
            candidates,
        } = &opportunity.response
        else {
            panic!("{opportunity:?}")
        };
        assert_eq!((*lower, *max), (min, u32::MAX));
        assert_eq!(candidates.len(), usize::from(player != P0));
        let (invalid, expected) = if player == P0 {
            (
                InteractionResponse::Choose {
                    choice_id: InteractionChoiceId(format!("{}.d0", opportunity.interaction_id.0)),
                },
                InteractionReasonCode::MalformedResponse,
            )
        } else {
            (
                InteractionResponse::Number { value: min - 1 },
                InteractionReasonCode::ConstraintUnsatisfied,
            )
        };
        let error = submit_interaction(
            r.state_mut(),
            player,
            InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response: invalid,
            },
        )
        .unwrap_err();
        assert_eq!(error.code, expected);
        let response = match amount {
            Some(value) => InteractionResponse::Number { value },
            None => InteractionResponse::Choose {
                choice_id: candidates[0].id.clone(),
            },
        };
        submit_interaction(
            r.state_mut(),
            player,
            InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response,
            },
        )
        .unwrap();
    }
    for player in [P0, P1] {
        let filtered = filter_state_for_viewer(r.state(), player);
        let view = derive_viewer_interaction(r.state(), &filtered, player);
        let opportunity = &view.opportunities[0];
        let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
            panic!("{opportunity:?}")
        };
        assert_eq!(choices.len(), 1);
        submit_interaction(
            r.state_mut(),
            player,
            InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response: InteractionResponse::Choose {
                    choice_id: choices[0].id.clone(),
                },
            },
        )
        .unwrap();
    }
    assert_eq!(r.state().players[2].life_lost_this_turn, u32::MAX);
}
