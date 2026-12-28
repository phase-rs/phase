//! CR 702.96a + CR 608.2c + CR 701.23a: Winds of Abandon — "Exile target creature
//! you don't control. For each creature exiled this way, its controller searches
//! their library for a basic land card. Those players put those cards onto the
//! battlefield tapped, then shuffle."
//!
//! Overload replaces only the word "target". "Put those cards onto the
//! battlefield" names the cards the search found, so it must still move exactly
//! those cards. REVERT-FAIL: promoting that move to its mass counterpart puts
//! every card of every library onto the battlefield.
//!
//! "For each creature exiled this way, its controller" names each member in turn
//! (CR 608.2c). REVERT-FAIL: an unbound member makes the caster act for everyone.
//! March of Souls covers the same wording with no targets and no search.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

/// Winds of Abandon — verbatim Oracle text (Scryfall).
const WINDS: &str = concat!(
    "Exile target creature you don't control. For each creature exiled this way, its controller ",
    "searches their library for a basic land card. Those players put those cards onto the ",
    "battlefield tapped, then shuffle.\n",
    "Overload {4}{W}{W} (You may cast this spell for its overload cost. If you do, change ",
    "\"target\" in its text to \"each.\")",
);

/// Three basics on top of two nonland cards, so a mass move is visible as extra
/// permanents of either kind.
fn stock_library(scenario: &mut GameScenario, player: PlayerId) {
    scenario.with_library_top(player, &["Filler A", "Filler B"]);
    for _ in 0..3 {
        scenario
            .add_land_to_library_top(player, "Plains")
            .as_basic();
    }
}

struct Board {
    runner: GameRunner,
    winds: ObjectId,
    own: ObjectId,
    /// Creatures the caster doesn't control: two of P1's, then one of P2's.
    theirs: [ObjectId; 3],
}

fn board() -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let own = scenario.add_creature(P0, "Own Bear", 2, 2).id();
    let theirs = [
        scenario.add_creature(P1, "Bear One", 2, 2).id(),
        scenario.add_creature(P1, "Bear Two", 2, 2).id(),
        scenario.add_creature(P2, "Wolf", 2, 2).id(),
    ];
    for player in [P0, P1, P2] {
        stock_library(&mut scenario, player);
    }
    let winds = {
        let mut spell = scenario.add_spell_to_hand(P0, "Winds of Abandon", false);
        spell.from_oracle_text_with_keywords(&["Overload"], WINDS);
        spell.id()
    };
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless; 4]
            .into_iter()
            .chain([ManaType::White; 2])
            .map(|ty| ManaUnit::new(ty, ObjectId(0), false, vec![]))
            .collect(),
    );
    Board {
        runner: scenario.build(),
        winds,
        own,
        theirs,
    }
}

/// Cast through the real pipeline and answer every prompt; returns each search's
/// player and chosen card, in order.
fn cast(
    runner: &mut GameRunner,
    winds: ObjectId,
    decision: AlternativeCastDecision,
    target: Option<ObjectId>,
) -> Vec<(PlayerId, ObjectId)> {
    let card_id = runner.state().objects[&winds].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: winds,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast begins");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AlternativeCastChoice { .. }
        ),
        "reach: overload is offered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAlternativeCast { choice: decision })
        .expect("choose cost");

    let mut searches = Vec::new();
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                let target = target.expect("CR 702.96b: an overloaded spell has no targets");
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![engine::types::ability::TargetRef::Object(target)],
                    })
                    .expect("choose target");
            }
            WaitingFor::SearchChoice { player, cards, .. } => {
                let found = cards[0];
                searches.push((player, found));
                runner
                    .act(GameAction::SelectCards { cards: vec![found] })
                    .expect("choose basic");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return searches,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("the spell never finished resolving");
}

/// Exactly the found cards entered: tapped, under their searcher's control.
fn assert_only_found_cards_entered(
    runner: &GameRunner,
    searches: &[(PlayerId, ObjectId)],
    already_there: &[ObjectId],
) {
    let state = runner.state();
    let mut expected: Vec<ObjectId> = searches.iter().map(|(_, card)| *card).collect();
    expected.extend(already_there);
    expected.sort();
    let mut battlefield: Vec<ObjectId> = state.battlefield.iter().copied().collect();
    battlefield.sort();
    assert_eq!(battlefield, expected, "only the found basics may enter");
    for (player, card) in searches {
        let land = &state.objects[card];
        assert_eq!(land.controller, *player, "its searcher controls the land");
        assert!(land.tapped, "the land enters tapped");
    }
    for player in &state.players {
        let found = searches.iter().filter(|(p, _)| *p == player.id).count();
        assert_eq!(
            player.library.len(),
            5 - found,
            "{:?} loses only the cards they found",
            player.id
        );
    }
}

#[test]
fn overload_exiles_each_and_puts_only_the_found_basics() {
    let Board {
        mut runner,
        winds,
        own,
        theirs,
    } = board();
    let searches = cast(
        &mut runner,
        winds,
        AlternativeCastDecision::Alternative,
        None,
    );

    for creature in theirs {
        assert_eq!(runner.state().objects[&creature].zone, Zone::Exile);
    }
    // One search per exiled creature, each by that creature's controller.
    let mut searchers: Vec<PlayerId> = searches.iter().map(|(p, _)| *p).collect();
    searchers.sort();
    assert_eq!(searchers, vec![P1, P1, P2]);
    assert_only_found_cards_entered(&runner, &searches, &[own]);
}

#[test]
fn normal_cast_exiles_one_and_puts_one_basic() {
    let Board {
        mut runner,
        winds,
        own,
        theirs: [bear_one, bear_two, wolf],
    } = board();
    let searches = cast(
        &mut runner,
        winds,
        AlternativeCastDecision::Normal,
        Some(wolf),
    );

    assert_eq!(runner.state().objects[&wolf].zone, Zone::Exile);
    assert_eq!(searches.len(), 1);
    assert_eq!(searches[0].0, P2);
    assert_only_found_cards_entered(&runner, &searches, &[own, bear_one, bear_two]);
}

/// March of Souls — verbatim Oracle text (MTGJSON).
const MARCH: &str = concat!(
    "Destroy all creatures. They can't be regenerated. For each creature destroyed this way, ",
    "its controller creates a 1/1 white Spirit creature token with flying.",
);

#[test]
fn march_of_souls_gives_each_destroyed_creatures_controller_a_spirit() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature(P0, "Own Bear", 2, 2);
    scenario.add_creature(P1, "Bear One", 2, 2);
    scenario.add_creature(P1, "Bear Two", 2, 2);
    scenario.add_creature(P2, "Wolf", 2, 2);
    let march = {
        let mut spell = scenario.add_spell_to_hand(P0, "March of Souls", false);
        spell.from_oracle_text(MARCH);
        spell.id()
    };
    let mut runner = scenario.build();
    runner.cast(march).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    let mut controllers: Vec<PlayerId> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .inspect(|object| assert!(object.is_token, "only Spirits remain: {}", object.name))
        .map(|object| object.controller)
        .collect();
    controllers.sort();
    assert_eq!(controllers, vec![P0, P1, P1, P2]);
}
