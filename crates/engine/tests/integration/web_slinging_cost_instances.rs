//! A spell with two web-slinging costs is offered for each of them, and the cast pays
//! the one it names: Spiders-Man, Heroic Horde has its own web-slinging {4}{G}{G}, and
//! Amazing Spider-Man ("Each legendary spell you cast that's one or more colors has
//! web-slinging {G}{W}{U}") gives it a second.
//!
//! CR 113.2c: "If an object has multiple instances of the same ability, each instance
//! functions independently." CR 601.2b + CR 118.9a: one alternative cost applies, and
//! the caster announces which.

use engine::ai_support::legal_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const SPIDERS_MAN: &str = "Spiders-Man, Heroic Horde";
const AMAZING_SPIDER_MAN: &str = "Amazing Spider-Man";

/// Spiders-Man's own web-slinging {4}{G}{G}.
fn printed() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        generic: 4,
    }
}

/// Amazing Spider-Man's web-slinging {G}{W}{U}.
fn granted() -> ManaCost {
    ManaCost::Cost {
        shards: vec![
            ManaCostShard::Green,
            ManaCostShard::White,
            ManaCostShard::Blue,
        ],
        generic: 0,
    }
}

struct Board {
    runner: GameRunner,
    spiders_man: ObjectId,
    /// `None` when the board has no Amazing Spider-Man.
    amazing: Option<ObjectId>,
    tapped_creature: ObjectId,
}

/// Spiders-Man in P0's hand, a tapped 2/1 to return, and one mana per letter of `mana`
/// floating. Amazing Spider-Man is on P0's battlefield, untapped, if `with_grantor`.
fn board(mana: &str, with_grantor: bool) -> Option<Board> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    let amazing =
        with_grantor.then(|| scenario.add_real_card(P0, AMAZING_SPIDER_MAN, Zone::Battlefield, db));
    let spiders_man = scenario.add_real_card(P0, SPIDERS_MAN, Zone::Hand, db);
    let tapped_creature = scenario.add_vanilla(P0, 2, 1);
    let pool = mana
        .chars()
        .map(|letter| {
            let color = match letter {
                'W' => ManaType::White,
                'U' => ManaType::Blue,
                'G' => ManaType::Green,
                'C' => ManaType::Colorless,
                other => panic!("no mana letter {other}"),
            };
            ManaUnit::new(color, ObjectId(0), false, vec![])
        })
        .collect();
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    tap(&mut runner, tapped_creature);
    Some(Board {
        runner,
        spiders_man,
        amazing,
        tapped_creature,
    })
}

fn tap(runner: &mut GameRunner, creature: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&creature)
        .unwrap()
        .tapped = true;
}

/// The (returned creature, announced cost) of every web-slinging cast offered for `card`.
fn offers(runner: &GameRunner, card: ObjectId) -> Vec<(ObjectId, Option<ManaCost>)> {
    legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::CastSpellAsWebSlinging {
                hand_object,
                creature_to_return,
                web_slinging_cost,
                ..
            } if hand_object == card => Some((creature_to_return, web_slinging_cost)),
            _ => None,
        })
        .collect()
}

fn web_sling(
    runner: &GameRunner,
    card: ObjectId,
    creature_to_return: ObjectId,
    web_slinging_cost: Option<ManaCost>,
) -> GameAction {
    GameAction::CastSpellAsWebSlinging {
        hand_object: card,
        card_id: runner.state().objects[&card].card_id,
        creature_to_return,
        web_slinging_cost,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn floating(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

/// Spiders-Man resolved, and its "if they were cast using web-slinging" trigger gave
/// 3 life and two Spiders (CR 702.188a: whichever web-slinging cost was paid).
fn assert_web_slung(runner: &GameRunner) {
    let names = runner.battlefield_names();
    assert!(names.iter().any(|name| name == SPIDERS_MAN), "{names:?}");
    let spiders = names.iter().filter(|name| *name == "Spider").count();
    assert_eq!(spiders, 2, "{names:?}");
    assert_eq!(runner.life(P0), 23);
}

/// The reported board: exactly {G}{W}{U} is available, which pays the granted cost and
/// not Spiders-Man's own.
#[test]
fn the_granted_cost_is_offered_beside_an_unpayable_printed_one() {
    let Some(mut b) = board("GWU", true) else {
        return;
    };
    assert_eq!(
        offers(&b.runner, b.spiders_man),
        [(b.tapped_creature, Some(granted()))]
    );
    let action = web_sling(&b.runner, b.spiders_man, b.tapped_creature, Some(granted()));
    assert!(legal_actions(b.runner.state()).contains(&action));
    b.runner.act(action).expect("the offered cast is accepted");
    assert_eq!(floating(&b.runner), 0);
    assert_eq!(
        b.runner.state().objects[&b.tapped_creature].zone,
        Zone::Hand
    );
    b.runner.advance_until_stack_empty();
    assert_web_slung(&b.runner);
}

/// With {4}{G}{G} available too, both costs are offered and each cast pays its own.
#[test]
fn both_costs_are_offered_and_each_cast_pays_the_one_it_names() {
    for (cost, left) in [(printed(), 0), (granted(), 3)] {
        let Some(mut b) = board("GGWUCC", true) else {
            return;
        };
        let mut offered = offers(&b.runner, b.spiders_man);
        offered.sort();
        let mut expected = vec![
            (b.tapped_creature, Some(printed())),
            (b.tapped_creature, Some(granted())),
        ];
        expected.sort();
        assert_eq!(offered, expected);

        let action = web_sling(&b.runner, b.spiders_man, b.tapped_creature, Some(cost));
        b.runner.act(action).expect("the offered cast is accepted");
        assert_eq!(floating(&b.runner), left);
        b.runner.advance_until_stack_empty();
        assert_web_slung(&b.runner);
    }
}

/// A cast that names no cost is refused when there are two, and nothing is paid. With
/// one web-slinging cost, as in a game recorded before costs were named, it pays that.
#[test]
fn an_unnamed_cost_is_refused_only_when_there_are_several() {
    let Some(mut b) = board("GGWUCC", true) else {
        return;
    };
    let unnamed = web_sling(&b.runner, b.spiders_man, b.tapped_creature, None);
    b.runner
        .act(unnamed)
        .expect_err("two web-slinging costs, and none announced");
    assert_eq!(floating(&b.runner), 6);
    assert_eq!(b.runner.state().objects[&b.spiders_man].zone, Zone::Hand);
    assert!(matches!(
        b.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    let Some(mut b) = board("GGWUCC", false) else {
        return;
    };
    let unnamed = web_sling(&b.runner, b.spiders_man, b.tapped_creature, None);
    b.runner.act(unnamed).expect("the only web-slinging cost");
    assert_eq!(floating(&b.runner), 0);
    b.runner.advance_until_stack_empty();
    assert_web_slung(&b.runner);
}

/// Without Amazing Spider-Man the spell doesn't have web-slinging {G}{W}{U}: it isn't
/// offered, and naming it is refused.
#[test]
fn a_cost_the_spell_does_not_have_cannot_be_named() {
    let Some(mut b) = board("GGWUCC", false) else {
        return;
    };
    assert_eq!(
        offers(&b.runner, b.spiders_man),
        [(b.tapped_creature, Some(printed()))]
    );
    let action = web_sling(&b.runner, b.spiders_man, b.tapped_creature, Some(granted()));
    b.runner
        .act(action)
        .expect_err("no ability gives the spell web-slinging {G}{W}{U}");
    assert_eq!(floating(&b.runner), 6);
    assert_eq!(b.runner.state().objects[&b.spiders_man].zone, Zone::Hand);
}

/// CR 601.2f: the announced cost is locked before the creature is returned, so returning
/// Amazing Spider-Man itself still pays {G}{W}{U}.
#[test]
fn the_grantor_itself_can_be_returned_for_the_cost_it_grants() {
    let Some(mut b) = board("GWU", true) else {
        return;
    };
    let amazing = b.amazing.expect("the board has Amazing Spider-Man");
    tap(&mut b.runner, amazing);
    let action = web_sling(&b.runner, b.spiders_man, amazing, Some(granted()));
    assert!(legal_actions(b.runner.state()).contains(&action));
    b.runner.act(action).expect("the offered cast is accepted");
    assert_eq!(floating(&b.runner), 0);
    assert_eq!(b.runner.state().objects[&amazing].zone, Zone::Hand);
    b.runner.advance_until_stack_empty();
    assert_web_slung(&b.runner);
}

/// Cast for its mana cost {1}{G}, Spiders-Man wasn't cast using web-slinging, so its
/// trigger gives nothing.
#[test]
fn a_normal_cast_is_not_a_web_slinging_cast() {
    let Some(mut b) = board("GC", true) else {
        return;
    };
    let action = GameAction::CastSpell {
        object_id: b.spiders_man,
        card_id: b.runner.state().objects[&b.spiders_man].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    b.runner.act(action).expect("{1}{G} is floating");
    b.runner.advance_until_stack_empty();
    let names = b.runner.battlefield_names();
    assert!(names.iter().any(|name| name == SPIDERS_MAN), "{names:?}");
    assert!(!names.iter().any(|name| name == "Spider"), "{names:?}");
    assert_eq!(b.runner.life(P0), 20);
}
