//! CR 608.2c + CR 109.4: "That player or that planeswalker's controller" names the
//! targeted player, or the controller of the targeted planeswalker, as the player who
//! acts. Every card is the printed card from the integration fixture.

use crate::support::{assert_complete, pass_until_prompt, shared_card_db};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const BOLAS: &str = "Nicol Bolas, Planeswalker";
const GIDEON: &str = "Gideon Jura";
const CHANDRA: &str = "Chandra Nalaar";
const STONE: &str = "Mind Stone";
const SWAMP: &str = "Swamp";
const BEARS: &str = "Grizzly Bears";
const BOOMERANG: &str = "Boomerang";
const PLUS_THREE: usize = 0;
const MINUS_TWO: usize = 1;
const MINUS_NINE: usize = 2;

fn main_phase(players: u8) -> GameScenario {
    let mut s = GameScenario::new_n_player(players, 7);
    s.at_phase(Phase::PreCombatMain);
    s
}

/// `n` copies of a printed card, in ascending object id order.
fn cards(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    zone: Zone,
    n: usize,
) -> Vec<ObjectId> {
    let db = shared_card_db().expect("integration card fixture");
    (0..n)
        .map(|_| s.add_real_card(player, name, zone, db))
        .collect()
}

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    cards(s, player, name, zone, 1)[0]
}

fn pool(s: &mut GameScenario, player: PlayerId, mana: &[ManaType]) {
    let units = mana
        .iter()
        .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
    s.with_mana_pool(player, units);
}

/// Nicol Bolas with enough loyalty for [−9]. CR 306.5c: loyalty is the number
/// of loyalty counters.
fn ready_bolas(r: &mut GameRunner, bolas: ObjectId) {
    let obj = r.state_mut().objects.get_mut(&bolas).unwrap();
    obj.set_loyalty(Some(9));
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, 9);
}

/// Word of Seizing in P2's hand, with the mana to cast it.
fn word_of_seizing(s: &mut GameScenario) -> ObjectId {
    pool(
        s,
        P2,
        &[
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    card(s, P2, "Word of Seizing", Zone::Hand)
}

/// With P0's spell or ability on the stack, P2 responds with Word of Seizing ("gain
/// control of it until end of turn") on P1's Gideon Jura. The stack then resolves up to
/// the first prompt. CR 613.1b: control changes in Layer 2, so Gideon's base controller
/// is still P1.
fn seize(r: &mut GameRunner, word: ObjectId, gideon: ObjectId) -> Outcome {
    for _ in [P0, P1] {
        r.act(GameAction::PassPriority)
            .expect("P0 and P1 pass so P2 can respond");
    }
    let out = r.cast(word).target_object(gideon).resolve();
    out.assert_zone(&[word], Zone::Graveyard);
    out.assert_controls(P2, gideon);
    assert_eq!(out.state().objects[&gideon].base_controller, Some(P1));
    out
}

fn loyalty(state: &GameState, id: ObjectId) -> Option<u32> {
    state.objects[&id].loyalty(Reader::Outside)
}

fn assert_zone(state: &GameState, ids: &[ObjectId], zone: Zone) {
    for id in ids {
        assert_eq!(state.objects[id].zone, zone, "{}", state.objects[id].name);
    }
}

/// Asserts the pending discard prompt; `pool` is in ascending object id order.
fn assert_discard_prompt(state: &GameState, chooser: PlayerId, n: usize, pool: &[ObjectId]) {
    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        ..
    } = &state.waiting_for
    else {
        panic!("expected a discard prompt, got {:?}", state.waiting_for);
    };
    let mut offered = cards.clone();
    offered.sort();
    assert_eq!((*player, *count, &offered[..]), (chooser, n, pool));
}

fn select(r: &mut GameRunner, ids: &[ObjectId]) {
    r.act(GameAction::SelectCards {
        cards: ids.to_vec(),
    })
    .expect("the selection is legal");
}

/// The legal targets the pending target prompt offers, sorted.
fn offered_targets(r: &GameRunner) -> Vec<TargetRef> {
    let WaitingFor::TargetSelection { target_slots, .. } = &r.state().waiting_for else {
        panic!("expected a target prompt, got {:?}", r.state().waiting_for);
    };
    assert_eq!(target_slots.len(), 1);
    let mut legal = target_slots[0].legal_targets.clone();
    legal.sort();
    legal
}

fn begin_activation(r: &mut GameRunner, source_id: ObjectId, ability_index: usize) {
    r.act(GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("the loyalty ability can be activated");
}

fn choose_target(r: &mut GameRunner, target: TargetRef) {
    r.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .expect("the target is legal");
}

/// Three seats, each with eight Mind Stones and eight or nine Swamps in hand.
/// P1 owns and controls Gideon Jura, and P2 also holds Word of Seizing to take it.
struct Board {
    r: GameRunner,
    bolas: ObjectId,
    gideon: ObjectId,
    word: ObjectId,
    stones: [Vec<ObjectId>; 3],
    hands: [Vec<ObjectId>; 3],
}

fn board() -> Board {
    let mut s = main_phase(3);
    let bolas = card(&mut s, P0, BOLAS, Zone::Battlefield);
    let gideon = card(&mut s, P1, GIDEON, Zone::Battlefield);
    let stones = [P0, P1, P2].map(|p| cards(&mut s, p, STONE, Zone::Battlefield, 8));
    let hands = [(P0, 8), (P1, 8), (P2, 9)].map(|(p, n)| cards(&mut s, p, SWAMP, Zone::Hand, n));
    let word = word_of_seizing(&mut s);
    let mut r = s.build();
    ready_bolas(&mut r, bolas);
    Board {
        r,
        bolas,
        gideon,
        word,
        stones,
        hands,
    }
}

impl Board {
    /// P2 discards seven of nine cards, then sacrifices seven of nine permanents.
    fn p2_discards_then_sacrifices_seven(mut self, halted: &Outcome) {
        assert_discard_prompt(halted.state(), P2, 7, &self.hands[2]);
        // CR 606.4 + CR 704.5i + CR 113.7a: the cost left Bolas at 0 loyalty, and
        // the ability resolves without its source.
        halted.assert_zone(&[self.bolas], Zone::Graveyard);
        // CR 701.9b: P2 chooses, here the last seven.
        let discarded = self.hands[2].split_off(2);
        select(&mut self.r, &discarded);

        let WaitingFor::EffectZoneChoice {
            player: P2,
            count: 7,
            up_to: false,
            effect_kind: EffectKind::Sacrifice,
            cards: offered,
            ..
        } = &self.r.state().waiting_for
        else {
            panic!(
                "expected P2 to sacrifice seven, got {:?}",
                self.r.state().waiting_for
            );
        };
        let mut offered = offered.clone();
        offered.sort();
        let mut controlled = self.stones[2].clone();
        controlled.push(self.gideon);
        controlled.sort();
        assert_eq!(offered, controlled);
        let mut sacrificed = self.stones[2].split_off(2);
        sacrificed.push(self.gideon);
        select(&mut self.r, &sacrificed);

        let state = self.r.state();
        assert_complete(state);
        assert_zone(state, &discarded, Zone::Graveyard);
        assert_zone(state, &sacrificed, Zone::Graveyard);
        // CR 701.21a: a sacrificed permanent goes to its owner's graveyard.
        assert!(state.players[1].graveyard.contains(&self.gideon));
        // P2 keeps two of each; P0 and P1 lose nothing.
        for seat in 0..3 {
            assert_zone(state, &self.hands[seat], Zone::Hand);
            assert_zone(state, &self.stones[seat], Zone::Battlefield);
        }
    }
}

#[test]
fn minus_nine_at_a_planeswalker_makes_its_current_controller_discard_and_sacrifice() {
    let mut b = board();
    begin_activation(&mut b.r, b.bolas, MINUS_NINE);
    choose_target(&mut b.r, TargetRef::Object(b.gideon));
    let halted = seize(&mut b.r, b.word, b.gideon);
    // CR 120.3c: the damage removes loyalty, and no player loses life.
    for player in [P0, P1, P2] {
        halted.assert_life_delta(player, 0);
    }
    // CR 704.3: state-based actions wait for priority, so Gideon at 0 loyalty is
    // still on the battlefield to be sacrificed.
    assert_eq!(loyalty(halted.state(), b.gideon), Some(0));
    halted.assert_zone(&[b.gideon], Zone::Battlefield);
    b.p2_discards_then_sacrifices_seven(&halted);
}

#[test]
fn minus_nine_at_a_player_makes_that_player_discard_and_sacrifice() {
    let mut b = board();
    begin_activation(&mut b.r, b.bolas, MINUS_NINE);
    choose_target(&mut b.r, TargetRef::Player(P2));
    let halted = seize(&mut b.r, b.word, b.gideon);
    // CR 120.3a: only the targeted player loses life.
    halted.assert_life_delta(P2, -7);
    halted.assert_life_delta(P0, 0);
    halted.assert_life_delta(P1, 0);
    b.p2_discards_then_sacrifices_seven(&halted);
}

/// CR 609.3: with fewer than seven, all of them go and nothing is chosen.
#[test]
fn minus_nine_does_as_much_as_possible_with_fewer_than_seven() {
    // An empty hand leaves no discarded card behind, so only the inherited
    // target can name the player who sacrifices.
    for hand_size in [0, 1, 3] {
        let mut s = main_phase(2);
        let bolas = card(&mut s, P0, BOLAS, Zone::Battlefield);
        let own_stones = cards(&mut s, P0, STONE, Zone::Battlefield, 8);
        let own_hand = cards(&mut s, P0, SWAMP, Zone::Hand, 2);
        let gideon = card(&mut s, P1, GIDEON, Zone::Battlefield);
        let their_stones = cards(&mut s, P1, STONE, Zone::Battlefield, 2);
        let their_hand = cards(&mut s, P1, SWAMP, Zone::Hand, hand_size);
        let mut r = s.build();
        ready_bolas(&mut r, bolas);

        let out = r
            .activate(bolas, MINUS_NINE)
            .target_object(gideon)
            .resolve();
        assert_complete(out.state());
        out.assert_zone(&their_hand, Zone::Graveyard);
        out.assert_zone(&their_stones, Zone::Graveyard);
        out.assert_zone(&[gideon], Zone::Graveyard);
        out.assert_zone(&own_stones, Zone::Battlefield);
        out.assert_zone(&own_hand, Zone::Hand);
    }

    let mut s = main_phase(2);
    let bolas = card(&mut s, P0, BOLAS, Zone::Battlefield);
    let own_stones = cards(&mut s, P0, STONE, Zone::Battlefield, 8);
    let own_hand = cards(&mut s, P0, SWAMP, Zone::Hand, 2);
    let mut r = s.build();
    ready_bolas(&mut r, bolas);
    let out = r.activate(bolas, MINUS_NINE).target_player(P1).resolve();
    assert_complete(out.state());
    out.assert_life_delta(P1, -7);
    out.assert_zone(&own_stones, Zone::Battlefield);
    out.assert_zone(&own_hand, Zone::Hand);
}

/// Ruling: "If the damage from Nicol Bolas's third ability is prevented or
/// redirected, the rest of the effect will still happen."
#[test]
fn minus_nine_still_discards_and_sacrifices_when_the_damage_is_prevented() {
    let mut s = main_phase(2);
    let bolas = card(&mut s, P0, BOLAS, Zone::Battlefield);
    // "Prevent all damage that would be dealt to you."
    let chasm = card(&mut s, P1, "Glacial Chasm", Zone::Battlefield);
    let stone = card(&mut s, P1, STONE, Zone::Battlefield);
    let hand = cards(&mut s, P1, SWAMP, Zone::Hand, 3);
    let mut r = s.build();
    ready_bolas(&mut r, bolas);

    let out = r.activate(bolas, MINUS_NINE).target_player(P1).resolve();
    assert_complete(out.state());
    out.assert_life_delta(P1, 0);
    out.assert_zone(&hand, Zone::Graveyard);
    out.assert_zone(&[chasm, stone], Zone::Graveyard);
}

/// CR 608.2b: with its only target gone the ability doesn't resolve.
#[test]
fn minus_nine_does_nothing_once_its_planeswalker_target_is_gone() {
    let mut s = main_phase(2);
    let bolas = card(&mut s, P0, BOLAS, Zone::Battlefield);
    let gideon = card(&mut s, P1, GIDEON, Zone::Battlefield);
    let stones = [P0, P1].map(|p| cards(&mut s, p, STONE, Zone::Battlefield, 2));
    let hands = [P0, P1].map(|p| cards(&mut s, p, SWAMP, Zone::Hand, 2));
    let boomerang = card(&mut s, P1, BOOMERANG, Zone::Hand);
    pool(&mut s, P1, &[ManaType::Blue; 2]);
    let mut r = s.build();
    ready_bolas(&mut r, bolas);

    begin_activation(&mut r, bolas, MINUS_NINE);
    choose_target(&mut r, TargetRef::Object(gideon));
    r.act(GameAction::PassPriority)
        .expect("P0 passes so P1 can respond");
    // "Return target permanent to its owner's hand."
    let out = r.cast(boomerang).target_object(gideon).resolve();

    assert_complete(out.state());
    out.assert_zone(&[boomerang, bolas], Zone::Graveyard);
    out.assert_zone(&[gideon], Zone::Hand);
    for seat in 0..2 {
        out.assert_zone(&stones[seat], Zone::Battlefield);
        out.assert_zone(&hands[seat], Zone::Hand);
    }
    assert_eq!((r.life(P0), r.life(P1)), (20, 20));
}

/// CR 608.2h: the planeswalker's controller is read as the spell resolves.
#[test]
fn blightning_reads_the_planeswalkers_controller_at_resolution() {
    let mut s = main_phase(3);
    let blightning = card(&mut s, P0, "Blightning", Zone::Hand);
    pool(
        &mut s,
        P0,
        &[ManaType::Black, ManaType::Red, ManaType::Colorless],
    );
    let gideon = card(&mut s, P1, GIDEON, Zone::Battlefield);
    let mut hands = [P0, P1, P2].map(|p| cards(&mut s, p, SWAMP, Zone::Hand, 3));
    let word = word_of_seizing(&mut s);
    let mut r = s.build();

    r.cast(blightning).target_object(gideon).commit();
    let halted = seize(&mut r, word, gideon);

    assert_discard_prompt(halted.state(), P2, 2, &hands[2]);
    // CR 120.3c: 3 damage takes Gideon Jura from 6 loyalty to 3.
    assert_eq!(loyalty(halted.state(), gideon), Some(3));
    let discarded = hands[2].split_off(1);
    select(&mut r, &discarded);
    assert_complete(r.state());
    assert_zone(r.state(), &discarded, Zone::Graveyard);
    for hand in &hands {
        assert_zone(r.state(), hand, Zone::Hand);
    }
}

/// "Rakdos's Return deals X damage to target opponent or planeswalker. That player
/// or that planeswalker's controller discards X cards."
#[test]
fn rakdoss_return_x_applies_to_both_kinds_of_target() {
    for at_own_planeswalker in [false, true] {
        let mut s = main_phase(3);
        let spell = card(&mut s, P0, "Rakdos's Return", Zone::Hand);
        pool(
            &mut s,
            P0,
            &[
                ManaType::Red,
                ManaType::Black,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        let chandra = card(&mut s, P0, CHANDRA, Zone::Battlefield);
        let gideon = card(&mut s, P1, GIDEON, Zone::Battlefield);
        card(&mut s, P1, BEARS, Zone::Battlefield);
        let hands = [P0, P1, P2].map(|p| cards(&mut s, p, SWAMP, Zone::Hand, 4));
        let mut r = s.build();
        let target = if at_own_planeswalker {
            TargetRef::Object(chandra)
        } else {
            TargetRef::Player(P1)
        };

        let card_id = r.state().objects[&spell].card_id;
        r.act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Rakdos's Return can be cast");
        let mut offered = None;
        loop {
            let action = match &r.state().waiting_for {
                WaitingFor::Priority { .. } => break,
                WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 2 },
                WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
                WaitingFor::TargetSelection { .. } => {
                    offered = Some(offered_targets(&r));
                    GameAction::ChooseTarget {
                        target: Some(target.clone()),
                    }
                }
                other => panic!("unexpected casting prompt: {other:?}"),
            };
            r.act(action).expect("the casting step is legal");
        }
        // CR 601.2c: no creature and not the caster, but the caster's planeswalker.
        assert_eq!(
            offered.expect("a target was chosen"),
            [
                TargetRef::Object(chandra),
                TargetRef::Object(gideon),
                TargetRef::Player(P1),
                TargetRef::Player(P2),
            ]
        );

        pass_until_prompt(&mut r);
        let (chooser, lost_life, chandra_loyalty) = if at_own_planeswalker {
            (P0, 0, 4)
        } else {
            (P1, 2, 6)
        };
        let seat = usize::from(chooser.0);
        assert_discard_prompt(r.state(), chooser, 2, &hands[seat]);
        assert_eq!(r.life(P1), 20 - lost_life);
        assert_eq!((r.life(P0), r.life(P2)), (20, 20));
        assert_eq!(loyalty(r.state(), chandra), Some(chandra_loyalty));

        let (kept, discarded) = hands[seat].split_at(2);
        select(&mut r, discarded);
        assert_complete(r.state());
        assert_zone(r.state(), discarded, Zone::Graveyard);
        assert_zone(r.state(), kept, Zone::Hand);
        for other in (0..3).filter(|&other| other != seat) {
            assert_zone(r.state(), &hands[other], Zone::Hand);
        }
    }
}

/// "[+3]: Destroy target noncreature permanent."
#[test]
fn plus_three_destroys_only_a_noncreature_permanent() {
    let mut s = main_phase(2);
    let bolas = card(&mut s, P0, BOLAS, Zone::Battlefield);
    let stone = card(&mut s, P1, STONE, Zone::Battlefield);
    let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
    let mut r = s.build();

    begin_activation(&mut r, bolas, PLUS_THREE);
    // Grizzly Bears is not offered.
    assert_eq!(
        offered_targets(&r),
        [TargetRef::Object(bolas), TargetRef::Object(stone)]
    );
    choose_target(&mut r, TargetRef::Object(stone));
    pass_until_prompt(&mut r);
    assert_complete(r.state());
    assert_zone(r.state(), &[stone], Zone::Graveyard);
    assert_zone(r.state(), &[bears], Zone::Battlefield);
    // CR 606.4: the cost added three counters to the printed five.
    assert_eq!(loyalty(r.state(), bolas), Some(8));
}

/// CR 611.2a: "[−2]: Gain control of target creature." states no duration, so it
/// outlasts Nicol Bolas.
#[test]
fn minus_two_keeps_the_creature_after_bolas_leaves() {
    let mut s = main_phase(2);
    let bolas = card(&mut s, P0, BOLAS, Zone::Battlefield);
    let bears = card(&mut s, P1, BEARS, Zone::Battlefield);
    let boomerang = card(&mut s, P0, BOOMERANG, Zone::Hand);
    pool(&mut s, P0, &[ManaType::Blue; 2]);
    let mut r = s.build();

    let out = r.activate(bolas, MINUS_TWO).target_object(bears).resolve();
    assert_complete(out.state());
    out.assert_controls(P0, bears);
    assert_eq!(loyalty(out.state(), bolas), Some(3));

    let out = r.cast(boomerang).target_object(bolas).resolve();
    assert_complete(out.state());
    out.assert_zone(&[bolas], Zone::Hand);
    out.assert_controls(P0, bears);
    assert_eq!(out.state().objects[&bears].owner, P1);
}
