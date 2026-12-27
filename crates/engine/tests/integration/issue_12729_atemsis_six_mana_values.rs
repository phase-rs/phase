//! phase-rs/phase#12729: Atemsis makes the damaged opponent lose only if its
//! controller reveals their hand and cards with at least six different mana
//! values are revealed this way (CR 608.2c + CR 701.20a, CR 104.3e).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const ATEMSIS: &str = "Flying\n{2}{U}, {T}: Draw two cards, then discard a card.\nWhenever \
Atemsis deals damage to an opponent, you may reveal your hand. If cards with at least six \
different mana values are revealed this way, that player loses the game.";

const MIRROR_GALLERY: &str = "The \"legend rule\" doesn't apply.";

const ONE_WITH_NOTHING: &str = "Discard your hand.";

const FIREBALL: &str = "This spell costs {1} more to cast for each target beyond the first.\n\
Fireball deals X damage divided evenly, rounded down, among any number of targets.";

const SIX_VALUES: [u32; 6] = [0, 1, 2, 3, 4, 5];

/// Three players. P1 holds six different mana values, so counting the wrong
/// hand fails every row where nobody may lose.
fn table() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 12729);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Plains", "Plains", "Plains"]);
    }
    add_hand(&mut scenario, P1, &SIX_VALUES);
    scenario
}

fn add_atemsis(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Atemsis, All-Seeing", 4, 5)
        .from_oracle_text_with_keywords(&["Flying"], ATEMSIS)
        .as_legendary()
        .id()
}

/// One card per mana value; 0 is a land, which has no mana cost (CR 202.3a).
fn add_hand(scenario: &mut GameScenario, player: PlayerId, values: &[u32]) -> Vec<ObjectId> {
    values
        .iter()
        .map(|&value| {
            if value == 0 {
                scenario.add_land_to_hand(player, "Land Card").id()
            } else {
                scenario
                    .add_creature_to_hand(player, "Creature Card", 2, 2)
                    .with_mana_cost(ManaCost::generic(value))
                    .id()
            }
        })
        .collect()
}

/// Passes priority until something else is asked, ordering triggers as given.
fn pass_to_prompt(runner: &mut GameRunner) {
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("priority passes");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("ordering is accepted");
            }
            _ => break,
        }
    }
}

fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner.advance_to_combat();
    runner.declare_attackers(attacks).expect("Atemsis attacks");
    pass_to_prompt(runner);
}

fn assert_optional_prompt(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "expected P0's \"may\" prompt, got {:?}",
        runner.state().waiting_for
    );
}

fn decide(runner: &mut GameRunner, accept: bool) -> Vec<GameEvent> {
    assert_optional_prompt(runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the \"may\" is answered")
        .events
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

fn eliminated(runner: &GameRunner) -> Vec<PlayerId> {
    runner
        .state()
        .players
        .iter()
        .filter(|player| player.is_eliminated)
        .map(|player| player.id)
        .collect()
}

/// Atemsis hits P1, P0 answers the "may", and the players who lost are returned.
fn hit_and_decide(
    scenario: GameScenario,
    atemsis: ObjectId,
    hand: &[ObjectId],
    accept: bool,
) -> Vec<PlayerId> {
    let mut runner = scenario.build();
    attack(&mut runner, &[(atemsis, AttackTarget::Player(P1))]);
    assert_eq!(runner.life(P1), 16, "reach guard: Atemsis connected");

    let events = decide(&mut runner, accept);

    assert_settled(&runner);
    if !accept {
        assert_eq!(reveals(&events), vec![]);
    } else if !hand.is_empty() {
        let mut expected = hand.to_vec();
        expected.sort_unstable();
        assert_eq!(reveals(&events), vec![(P0, expected)]);
    }
    eliminated(&runner)
}

fn hit_with_hand(values: &[u32], accept: bool) -> Vec<PlayerId> {
    let mut scenario = table();
    let atemsis = add_atemsis(&mut scenario);
    let hand = add_hand(&mut scenario, P0, values);
    hit_and_decide(scenario, atemsis, &hand, accept)
}

/// CR 104.3e: only the damaged opponent loses, and the game goes on.
#[test]
fn six_different_mana_values_make_the_damaged_opponent_lose() {
    assert_eq!(hit_with_hand(&SIX_VALUES, true), vec![P1]);
}

#[test]
fn five_different_mana_values_do_nothing() {
    assert_eq!(hit_with_hand(&[0, 1, 2, 3, 4, 4, 4], true), vec![]);
}

#[test]
fn declining_the_reveal_does_nothing() {
    assert_eq!(hit_with_hand(&SIX_VALUES, false), vec![]);
}

#[test]
fn accepting_with_an_empty_hand_does_nothing() {
    assert_eq!(hit_with_hand(&[], true), vec![]);
}

/// CR 202.3e: {X} in a hand is 0, so Fireball's mana value is 1.
#[test]
fn an_x_spell_in_hand_counts_x_as_zero() {
    for (values, losers) in [(&[0, 2, 3, 4, 5], vec![P1]), (&[0, 1, 2, 3, 4], vec![])] {
        let mut scenario = table();
        let atemsis = add_atemsis(&mut scenario);
        let mut hand = add_hand(&mut scenario, P0, values);
        hand.push(
            scenario
                .add_spell_to_hand_from_oracle(P0, "Fireball", false, FIREBALL)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::X, ManaCostShard::Red],
                    generic: 0,
                })
                .id(),
        );
        assert_eq!(
            hit_and_decide(scenario, atemsis, &hand, true),
            losers,
            "{values:?}"
        );
    }
}

/// CR 202.3d + CR 709.4b: Fire // Ice is mana value 4 in a hand.
#[test]
fn a_split_card_in_hand_counts_its_combined_mana_value() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    for (values, losers) in [(&[0, 1, 2, 3, 5], vec![P1]), (&[0, 1, 3, 4, 5], vec![])] {
        let mut scenario = table();
        let atemsis = add_atemsis(&mut scenario);
        let mut hand = add_hand(&mut scenario, P0, values);
        let fire = scenario.add_real_card(P0, "Fire", Zone::Hand, db);
        hand.push(fire);
        let mut runner = scenario.build();
        assert_eq!(runner.state().objects[&fire].effective_mana_value(), 4);
        attack(&mut runner, &[(atemsis, AttackTarget::Player(P1))]);
        assert_eq!(runner.life(P1), 16, "reach guard: Atemsis connected");

        let events = decide(&mut runner, true);

        assert_settled(&runner);
        hand.sort_unstable();
        assert_eq!(reveals(&events), vec![(P0, hand)]);
        assert_eq!(eliminated(&runner), losers, "{values:?}");
    }
}

/// Two Atemsis hit P1 and P2 in one combat, and P0 accepts the first trigger to
/// resolve. Returns the runner with the second trigger still on the stack, and
/// the opponent who lost to the first.
fn two_triggers_after_the_first_loss(
    mut scenario: GameScenario,
    hand: &[ObjectId],
) -> (GameRunner, PlayerId) {
    let first = add_atemsis(&mut scenario);
    let second = add_atemsis(&mut scenario);
    scenario.add_artifact_from_oracle(P0, "Mirror Gallery", MIRROR_GALLERY);
    let mut runner = scenario.build();
    attack(
        &mut runner,
        &[
            (first, AttackTarget::Player(P1)),
            (second, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(runner.life(P1), 16, "reach guard: the first Atemsis hit");
    assert_eq!(runner.life(P2), 16, "reach guard: the second Atemsis hit");

    let events = decide(&mut runner, true);

    let mut expected = hand.to_vec();
    expected.sort_unstable();
    assert_eq!(reveals(&events), vec![(P0, expected)]);
    let losers = eliminated(&runner);
    assert!(
        losers == [P1] || losers == [P2],
        "exactly one opponent is out, got {losers:?}"
    );
    assert_eq!(runner.state().stack.len(), 1, "the second trigger waits");
    (runner, losers[0])
}

/// CR 608.2c: a declined second reveal does not read the first one's cards.
#[test]
fn a_declined_trigger_does_not_read_an_earlier_reveal() {
    let mut scenario = table();
    let hand = add_hand(&mut scenario, P0, &SIX_VALUES);
    let (mut runner, loser) = two_triggers_after_the_first_loss(scenario, &hand);
    pass_to_prompt(&mut runner);

    let events = decide(&mut runner, false);

    assert_settled(&runner);
    assert_eq!(reveals(&events), vec![]);
    assert_eq!(eliminated(&runner), vec![loser]);
}

/// CR 608.2c: an accepted empty reveal does not read the first one's cards.
#[test]
fn an_empty_reveal_does_not_read_an_earlier_reveal() {
    let mut scenario = table();
    let mut hand = add_hand(&mut scenario, P0, &[0, 2, 3, 4, 5]);
    let one_with_nothing = scenario
        .add_spell_to_hand_from_oracle(P0, "One with Nothing", true, ONE_WITH_NOTHING)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    hand.push(one_with_nothing);
    scenario.add_basic_land(P0, ManaColor::Black);
    let (mut runner, loser) = two_triggers_after_the_first_loss(scenario, &hand);

    let card_id = runner.state().objects[&one_with_nothing].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: one_with_nothing,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts One with Nothing");
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1, "the trigger still waits");
    assert!(runner.state().players[0].hand.is_empty());
    pass_to_prompt(&mut runner);

    decide(&mut runner, true);

    assert_settled(&runner);
    assert_eq!(eliminated(&runner), vec![loser]);
}
