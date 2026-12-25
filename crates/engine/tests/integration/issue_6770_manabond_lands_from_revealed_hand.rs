//! phase-rs/phase#6770: "you may reveal your hand and put all land cards from it
//! onto the battlefield" moves the land cards out of the revealed hand, and the
//! discard that follows takes only what is left (CR 608.2c).
//!
//! "Your hand" is the ability's controller's (CR 109.5), including on a damage
//! trigger and on a shared team turn, where the trigger's scoped player is
//! another seat.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const MANABOND: &str = "At the beginning of your end step, you may reveal your hand and put all \
land cards from it onto the battlefield. If you do, discard your hand.";

const ATEMSIS: &str = "Flying\n{2}{U}, {T}: Draw two cards, then discard a card.\nWhenever \
Atemsis deals damage to an opponent, you may reveal your hand. If cards with at least six \
different mana values are revealed this way, that player loses the game.";

const RAKDOS_AUGERMAGE: &str = "First strike\n{T}: Reveal your hand and discard a card of target \
opponent's choice. Then that player reveals their hand and discards a card of your choice. \
Activate only as a sorcery.";

const NOXIOUS_VAPORS: &str = "Each player reveals their hand, chooses one card of each color from \
it, then discards all other nonland cards.";

/// Grizzly Bears and Runeclaw Bear are printed 2/2 vanilla creatures, so they
/// have no Oracle text to reproduce.
const BEARS: &str = "Grizzly Bears";
const RUNECLAW_BEAR: &str = "Runeclaw Bear";

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Each `CardsRevealed` event as its player and sorted cards.
fn reveals(events: &[GameEvent]) -> Vec<(PlayerId, Vec<ObjectId>)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => {
                let mut ids = card_ids.clone();
                ids.sort_unstable();
                Some((*player, ids))
            }
            _ => None,
        })
        .collect()
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the ability must finish resolving, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
}

fn assert_optional_prompt(runner: &GameRunner, expected: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == expected
        ),
        "expected the \"may\" prompt for {expected:?}, got {:?}",
        runner.state().waiting_for
    );
}

fn reach_end_step_prompt(runner: &mut GameRunner, expected: PlayerId) {
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().phase, Phase::End);
    assert_optional_prompt(runner, expected);
}

fn decide(runner: &mut GameRunner, accept: bool) -> Vec<GameEvent> {
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the \"may\" is answered")
        .events
}

struct Board {
    runner: GameRunner,
    lands: Vec<ObjectId>,
    nonlands: Vec<ObjectId>,
    /// P1's hand land and each player's tapped land on the battlefield.
    bystanders: Vec<ObjectId>,
}

impl Board {
    fn hand(&self) -> Vec<ObjectId> {
        let mut ids: Vec<ObjectId> = self.lands.iter().chain(&self.nonlands).copied().collect();
        ids.sort_unstable();
        ids
    }

    fn bystander_snapshot(&self) -> Vec<(Zone, bool, u64)> {
        self.bystanders
            .iter()
            .map(|id| {
                let object = &self.runner.state().objects[id];
                (object.zone, object.tapped, object.incarnation)
            })
            .collect()
    }
}

fn manabond_board(lands: &[&str], nonlands: &[&str]) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Manabond", MANABOND);
    let lands = lands
        .iter()
        .map(|name| scenario.add_land_to_hand(P0, name).id())
        .collect();
    let nonlands = nonlands
        .iter()
        .map(|name| scenario.add_creature_to_hand(P0, name, 2, 2).id())
        .collect();
    let opposing_hand_land = scenario.add_land_to_hand(P1, "Mountain").id();
    let tapped = [
        scenario.add_basic_land(P0, ManaColor::Green),
        scenario.add_basic_land(P1, ManaColor::Red),
    ];
    let mut runner = scenario.build();
    for id in tapped {
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .expect("battlefield land")
            .tapped = true;
    }
    Board {
        runner,
        lands,
        nonlands,
        bystanders: vec![opposing_hand_land, tapped[0], tapped[1]],
    }
}

fn accept_and_check(lands: &[&str], nonlands: &[&str]) {
    let mut board = manabond_board(lands, nonlands);
    let before = board.bystander_snapshot();
    let lands_played = board.runner.state().players[0].lands_played_this_turn;
    reach_end_step_prompt(&mut board.runner, P0);

    let events = decide(&mut board.runner, true);

    assert_settled(&board.runner);
    for &land in &board.lands {
        assert_eq!(zone(&board.runner, land), Zone::Battlefield, "hand land");
        assert_eq!(board.runner.state().objects[&land].controller, P0);
    }
    for &card in &board.nonlands {
        assert_eq!(zone(&board.runner, card), Zone::Graveyard, "nonland");
    }
    assert_eq!(reveals(&events), vec![(P0, board.hand())]);
    // CR 305.4: putting a land onto the battlefield is not playing it.
    assert_eq!(
        board.runner.state().players[0].lands_played_this_turn,
        lands_played
    );
    assert_eq!(board.bystander_snapshot(), before);
}

/// CR 608.2c + CR 701.20a: the hand's lands enter, the rest is discarded.
#[test]
fn manabond_puts_the_hands_lands_onto_the_battlefield() {
    accept_and_check(&["Forest", "Island"], &[BEARS]);
}

#[test]
fn manabond_puts_a_single_land_onto_the_battlefield() {
    accept_and_check(&["Forest"], &[BEARS]);
}

/// CR 118.12: "if you do" asks whether the controller chose to, not what moved.
#[test]
fn manabond_with_no_lands_still_reveals_and_discards() {
    accept_and_check(&[], &[BEARS, RUNECLAW_BEAR]);
}

#[test]
fn declining_manabond_reveals_moves_and_discards_nothing() {
    let mut board = manabond_board(&["Forest"], &[BEARS]);
    reach_end_step_prompt(&mut board.runner, P0);

    let events = decide(&mut board.runner, false);

    assert_settled(&board.runner);
    assert_eq!(board.runner.state().phase, Phase::End);
    for id in board.hand() {
        assert_eq!(zone(&board.runner, id), Zone::Hand);
    }
    assert!(board.runner.state().players[0].graveyard.is_empty());
    assert_eq!(reveals(&events), vec![]);
}

/// CR 701.20a: "reveal your hand" shows the controller's hand. Only the reveal is
/// asserted; the two chosen discards are not supported.
#[test]
fn rakdos_augermage_reveals_its_controllers_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let augermage = scenario
        .add_creature(P0, "Rakdos Augermage", 3, 2)
        .from_oracle_text_with_keywords(&["First strike"], RAKDOS_AUGERMAGE)
        .id();
    let card = scenario.add_card_to_hand(P0, "Forest");
    let mut runner = scenario.build();

    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: augermage,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the ability is activated")
        .events;
    while !runner.state().stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    {
        events.extend(runner.pass_holding_team().expect("priority passes"));
    }

    assert!(
        reveals(&events)
            .iter()
            .any(|(player, cards)| *player == P0 && cards.contains(&card)),
        "{events:?}"
    );
}

/// CR 109.5: on a damage trigger the damaged opponent is the scoped player, and
/// "your hand" is still the controller's.
#[test]
fn atemsis_reveals_only_its_controllers_hand() {
    for accept in [true, false] {
        let mut scenario = GameScenario::new_n_player(3, 6770);
        scenario.at_phase(Phase::PreCombatMain);
        let atemsis = scenario
            .add_creature(P0, "Atemsis, All-Seeing", 4, 5)
            .from_oracle_text_with_keywords(&["Flying"], ATEMSIS)
            .id();
        let hands = [
            scenario.add_card_to_hand(P0, "Forest"),
            scenario.add_card_to_hand(P1, "Island"),
            scenario.add_card_to_hand(P2, "Mountain"),
        ];
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(atemsis, AttackTarget::Player(P1))])
            .expect("Atemsis attacks P1");
        for _ in 0..16 {
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    runner.pass_holding_team().expect("priority passes");
                }
                WaitingFor::DeclareBlockers { .. } => {
                    runner.declare_blockers(&[]).expect("no blocks");
                }
                _ => break,
            }
        }
        assert_eq!(runner.life(P1), 16, "reach guard: Atemsis connected");
        assert_optional_prompt(&runner, P0);

        let events = decide(&mut runner, accept);

        assert_settled(&runner);
        let expected = if accept {
            vec![(P0, vec![hands[0]])]
        } else {
            vec![]
        };
        assert_eq!(reveals(&events), expected);
        // Atemsis's "six different mana values" condition is not parsed yet, so
        // accepting also makes P1 lose, and P1's cards leave the game
        // (CR 800.4a). Only the players still in the game keep their hands.
        for (owner, id) in [(P0, hands[0]), (P1, hands[1]), (P2, hands[2])] {
            if !(accept && owner == P1) {
                assert_eq!(zone(&runner, id), Zone::Hand);
            }
        }
    }
}

/// CR 805.4a + CR 109.5: on a shared team turn a teammate's Manabond triggers in
/// that team's end step and reads its own controller's hand.
#[test]
fn teammates_manabond_uses_its_controllers_hand_on_a_shared_turn() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 6770);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P1, "Manabond", MANABOND);
    let land = scenario.add_land_to_hand(P1, "Forest").id();
    let nonland = scenario.add_creature_to_hand(P1, BEARS, 2, 2).id();
    let teammate_land = scenario.add_land_to_hand(P0, "Island").id();
    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);
    reach_end_step_prompt(&mut runner, P1);

    let events = decide(&mut runner, true);

    assert_settled(&runner);
    let mut hand = vec![land, nonland];
    hand.sort_unstable();
    assert_eq!(reveals(&events), vec![(P1, hand)]);
    assert_eq!(zone(&runner, land), Zone::Battlefield);
    assert_eq!(runner.state().objects[&land].controller, P1);
    assert_eq!(zone(&runner, nonland), Zone::Graveyard);
    assert_eq!(zone(&runner, teammate_land), Zone::Hand);
}

/// CR 608.2f + CR 701.20a: each player still reveals their own hand. Only the
/// reveals are asserted; the choice and discard are not supported.
#[test]
fn noxious_vapors_reveals_each_players_own_hand() {
    let mut scenario = GameScenario::new_n_player(3, 6770);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Noxious Vapors", false, NOXIOUS_VAPORS)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![],
        })
        .id();
    let cards = [
        scenario.add_card_to_hand(P0, "Forest"),
        scenario.add_card_to_hand(P1, "Island"),
        scenario.add_card_to_hand(P2, "Mountain"),
    ];
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;

    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is cast")
        .events;
    while !runner.state().stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    {
        events.extend(runner.pass_holding_team().expect("priority passes"));
    }

    let mut revealed = reveals(&events);
    revealed.sort_by_key(|(player, _)| *player);
    assert_eq!(
        revealed,
        vec![
            (P0, vec![cards[0]]),
            (P1, vec![cards[1]]),
            (P2, vec![cards[2]]),
        ]
    );
}
