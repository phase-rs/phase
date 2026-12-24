//! Highcliff Felidar: a per-opponent "greatest power among creatures that
//! player controls" choice, then a destroy of every chosen creature.
//!
//! Oracle text (MTGJSON 5.3.0+20261203, matching Scryfall; no rulings):
//! "Vigilance\nWhen this creature enters, for each opponent, choose a creature
//! with the greatest power among creatures that player controls. Destroy those
//! creatures."
//!
//! Felidar's controller makes every choice (CR 608.2c + CR 608.2d), one for
//! each opponent, and none of them is a target (CR 115.10a). One player making
//! several choices picks their order (CR 101.4c). For each opponent, the
//! candidates are that opponent's creatures whose power equals the greatest
//! power among creatures THAT opponent controls: another player's bigger
//! creature never empties an opponent's pool. An opponent who controls no
//! creature contributes nothing (CR 609.3). Then every chosen creature is
//! destroyed (CR 701.8a).

use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor, ZoneOpponentChooserPurpose};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const FELIDAR: &str = "Vigilance\nWhen this creature enters, for each opponent, choose a creature with the greatest power among creatures that player controls. Destroy those creatures.";
const BLACK_KNIGHT: &str = "First strike (This creature deals combat damage before creatures without first strike.)\nProtection from white (This creature can't be blocked, targeted, dealt damage, or enchanted by anything white.)";
const WORD_OF_SEIZING: &str = "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nUntap target permanent and gain control of it until end of turn. It gains haste until end of turn.";

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Which of two tied greatest-power creatures Felidar's controller picks.
#[derive(Debug, Clone, Copy)]
enum TwinPick {
    Lower,
    Higher,
}

/// P0's Felidar in hand, with seven Plains to cast it.
fn add_felidar(scenario: &mut GameScenario) -> ObjectId {
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario
        .add_creature_to_hand(P0, "Highcliff Felidar", 5, 5)
        .from_oracle_text_with_keywords(&["Vigilance"], FELIDAR)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::White],
            generic: 5,
        })
        .id()
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Highcliff Felidar");
    assert_eq!(
        zone(runner, spell),
        Some(Zone::Stack),
        "reach: Felidar cast"
    );
}

fn zone(runner: &GameRunner, id: ObjectId) -> Option<Zone> {
    runner.state().objects.get(&id).map(|o| o.zone)
}

fn controller(runner: &GameRunner, id: ObjectId) -> PlayerId {
    runner.state().objects[&id].controller
}

/// What the resolution asked: every order prompt's candidates and every pool
/// prompt's sorted candidates, keyed by the opponent whose pool it is.
#[derive(Debug, Default)]
struct Trace {
    orders: Vec<Vec<PlayerId>>,
    pools: Vec<(PlayerId, Vec<ObjectId>)>,
}

impl Trace {
    fn pool_of(&self, opponent: PlayerId) -> &[ObjectId] {
        let mut found = self.pools.iter().filter(|(owner, _)| *owner == opponent);
        let (_, pool) = found
            .next()
            .unwrap_or_else(|| panic!("no pool prompt for {opponent:?}: {self:?}"));
        assert!(found.next().is_none(), "one pool per opponent: {self:?}");
        pool
    }
}

/// Resolve the stack through public actions. Order prompts (CR 101.4c) are
/// answered with the first candidate; each pool prompt with `pick`. Ends at
/// priority with an empty stack, which is asserted.
fn drive(runner: &mut GameRunner, mut pick: impl FnMut(&[ObjectId]) -> ObjectId) -> Trace {
    let mut trace = Trace::default();
    for _ in 0..300 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseFromZoneOpponentChooser {
                player,
                candidates,
                purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
                ..
            } => {
                assert_eq!(player, P0, "Felidar's controller orders its choices");
                let mut sorted = candidates.clone();
                sorted.sort();
                trace.orders.push(sorted);
                runner
                    .act(GameAction::ChooseZoneOpponentChooser {
                        opponent: candidates[0],
                    })
                    .expect("a legal order pick is accepted");
            }
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                ..
            } => {
                assert_eq!(player, P0, "Felidar's controller makes every choice");
                assert_eq!(count, 1, "one creature per opponent");
                let owner = controller(runner, cards[0]);
                assert!(
                    cards.iter().all(|id| controller(runner, *id) == owner),
                    "a pool holds one opponent's creatures: {cards:?}"
                );
                let mut sorted = cards.clone();
                sorted.sort();
                let chosen = pick(&sorted);
                trace.pools.push((owner, sorted));
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![chosen],
                    })
                    .expect("a legal pick is accepted");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                let _ = runner.pass_holding_team();
            }
            WaitingFor::Priority { .. } => return trace,
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("resolution did not finish: {trace:?}");
}

/// Four players. P1's greatest power is 4 (Boars over Bears), P2's is 3 (two
/// tied Hill Giants over Lions), P3 controls no creature. P0's Craw Wurm (6)
/// and Felidar (5) are bigger than every opponent's, and P1's Boars are bigger
/// than P2's Giants, so only a population scoped to each opponent offers any
/// candidate.
#[test]
fn each_opponent_loses_a_greatest_power_creature() {
    for twin in [TwinPick::Lower, TwinPick::Higher] {
        let mut scenario = GameScenario::new_n_player(4, 7031);
        scenario.at_phase(Phase::PreCombatMain);
        let wurm = scenario.add_creature(P0, "Craw Wurm", 6, 4).id();
        let boars = scenario.add_creature(P1, "Durkwood Boars", 4, 4).id();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let giant_a = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
        let giant_b = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
        let lions = scenario.add_creature(P2, "Savannah Lions", 2, 1).id();
        let plains = scenario.add_basic_land(P3, ManaColor::White);
        let felidar = add_felidar(&mut scenario);
        let mut runner = scenario.build();

        cast(&mut runner, felidar);
        let trace = drive(&mut runner, |pool| match twin {
            TwinPick::Lower => pool[0],
            TwinPick::Higher => pool[pool.len() - 1],
        });

        // Reach: both pool prompts were raised before any negative below.
        assert_eq!(trace.pools.len(), 2, "{twin:?}: {trace:?}");
        assert_eq!(
            trace.orders.first(),
            Some(&vec![P1, P2]),
            "{twin:?}: the creatureless opponent is never offered: {trace:?}"
        );
        assert_eq!(trace.pool_of(P1), &[boars][..], "{twin:?}");
        let mut giants = [giant_a, giant_b];
        giants.sort();
        assert_eq!(trace.pool_of(P2), &giants[..], "{twin:?}: tie offered");
        let (chosen, spared) = match twin {
            TwinPick::Lower => (giants[0], giants[1]),
            TwinPick::Higher => (giants[1], giants[0]),
        };

        assert_eq!(zone(&runner, boars), Some(Zone::Graveyard), "{twin:?}");
        assert_eq!(zone(&runner, chosen), Some(Zone::Graveyard), "{twin:?}");
        for survivor in [spared, lions, bears, wurm, felidar, plains] {
            assert_eq!(
                zone(&runner, survivor),
                Some(Zone::Battlefield),
                "{twin:?}: {survivor:?} untouched"
            );
        }
    }
}

/// Which creature is chosen is read as the trigger resolves: a creature whose
/// control changed in response is in its new controller's pool and ranked
/// against that player's creatures, and is destroyed into its owner's
/// graveyard.
#[test]
fn control_change_in_response_moves_the_creature_into_its_new_controllers_pool() {
    let mut scenario = GameScenario::new_n_player(3, 7032);
    scenario.at_phase(Phase::PreCombatMain);
    let boars = scenario.add_creature(P1, "Durkwood Boars", 4, 4).id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    for _ in 0..5 {
        scenario.add_basic_land(P2, ManaColor::Red);
    }
    let word = scenario
        .add_spell_to_hand(P2, "Word of Seizing", true)
        .from_oracle_text_with_keywords(&["Split second"], WORD_OF_SEIZING)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 3,
        })
        .id();
    let felidar = add_felidar(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, felidar);
    // Pass until Felidar has resolved, its trigger is on the stack, and P2
    // holds priority.
    for _ in 0..20 {
        let state = runner.state();
        let trigger_waiting = state.battlefield.contains(&felidar) && state.stack.len() == 1;
        if trigger_waiting && state.waiting_for == (WaitingFor::Priority { player: P2 }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 },
        "reach: P2 holds priority over Felidar's trigger"
    );
    let trigger = runner.state().stack[0].id;

    runner.cast(word).target_object(boars).commit();
    for _ in 0..20 {
        if runner.state().stack.len() == 1 {
            break;
        }
        let _ = runner.pass_holding_team();
    }
    assert_eq!(
        runner.state().stack[0].id,
        trigger,
        "reach: trigger pending"
    );
    assert_eq!(
        controller(&runner, boars),
        P2,
        "reach: Word of Seizing resolved"
    );
    assert_eq!(runner.state().objects[&boars].owner, P1);

    let trace = drive(&mut runner, |pool| pool[0]);

    assert_eq!(trace.pools.len(), 2, "{trace:?}");
    assert_eq!(trace.pool_of(P1), &[bears][..]);
    assert_eq!(
        trace.pool_of(P2),
        &[boars][..],
        "Boars (4) outrank P2's Giant (3)"
    );
    assert_eq!(zone(&runner, boars), Some(Zone::Graveyard));
    assert!(
        runner
            .state()
            .players
            .iter()
            .any(|p| p.id == P1 && p.graveyard.contains(&boars)),
        "destroyed into its owner's graveyard"
    );
    assert_eq!(zone(&runner, bears), Some(Zone::Graveyard));
    assert_eq!(zone(&runner, giant), Some(Zone::Battlefield));
}

/// CR 115.10a: the choice targets nothing, so protection from white does not
/// stop a white Felidar from choosing and destroying the creature.
#[test]
fn protection_from_white_does_not_stop_the_choice_or_destroy() {
    let mut scenario = GameScenario::new_n_player(3, 7033);
    scenario.at_phase(Phase::PreCombatMain);
    let knight = scenario
        .add_creature(P1, "Black Knight", 2, 2)
        .from_oracle_text_with_keywords(&["First strike", "Protection from white"], BLACK_KNIGHT)
        .id();
    let bears = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let felidar = add_felidar(&mut scenario);
    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&felidar]
            .color
            .contains(&ManaColor::White),
        "reach: Felidar is white, so protection from white is live"
    );

    cast(&mut runner, felidar);
    let trace = drive(&mut runner, |pool| pool[0]);

    assert_eq!(trace.pool_of(P1), &[knight][..]);
    assert_eq!(trace.pool_of(P2), &[bears][..]);
    assert_eq!(zone(&runner, knight), Some(Zone::Graveyard));
    assert_eq!(zone(&runner, bears), Some(Zone::Graveyard));
}
