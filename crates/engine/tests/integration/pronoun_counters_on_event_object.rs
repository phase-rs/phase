//! CR 608.2k: in a trigger about another object, "it" is that object, so the counters "on it"
//! are that object's and not the source's.
//!
//! The rows are the four printed cards that read such counters: Ichorplate Golem in its
//! intervening "if", Spider-Man Noir in a where-X count, and Cleopatra, Exiled Pharaoh and The
//! Ooze in a for-each count. Oracle text is verbatim from MTGJSON.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ICHORPLATE_GOLEM: &str = "Whenever a creature you control enters, if it has one or more oil counters on it, put an oil counter on it.\nCreatures you control with oil counters on them get +1/+1.";
const FURNACE_STRIDER: &str = "This creature enters with two oil counters on it.\nRemove an oil counter from this creature: Target creature you control gains haste until end of turn.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const SPIDER_MAN_NOIR: &str = "Menace\nWhenever a creature you control attacks alone, put a +1/+1 counter on it. Then surveil X, where X is the number of counters on it. (Look at the top X cards of your library, then put any number of them into your graveyard and the rest on top of your library in any order.)";
const CLEOPATRA: &str = "Allies — At the beginning of your end step, put a +1/+1 counter on each of up to two other target legendary creatures.\nBetrayal — Whenever a legendary creature with counters on it dies, draw a card for each counter on it. You lose 2 life.";
const MURDER: &str = "Destroy target creature.";
const THE_OOZE: &str = "Whenever a creature you control with a +1/+1 counter on it leaves the battlefield, create a Mutagen token for each +1/+1 counter on it. (A Mutagen token is an artifact with \"{1}, {T}, Sacrifice this token: Put a +1/+1 counter on target creature. Activate only as a sorcery.\")\n{T}: Exile target card from a graveyard. Create a Mutagen token.";
const BLACK_SUNS_ZENITH: &str =
    "Put X -1/-1 counters on each creature. Shuffle Black Sun's Zenith into its owner's library.";

fn oil() -> CounterType {
    CounterType::Generic("oil".to_string())
}

/// A counter that does nothing by itself.
fn charge() -> CounterType {
    CounterType::Generic("charge".to_string())
}

fn counters(runner: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn base() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest", "Forest", "Forest"]);
    scenario.with_library_top(P1, &["Forest", "Forest", "Forest"]);
    scenario
}

fn pass(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("a player with priority can pass");
}

/// Both players pass once, so only the top object of the stack resolves.
fn resolve_top_object(runner: &mut GameRunner) {
    pass(runner);
    pass(runner);
}

/// Passes priority until the stack is empty or a player has a choice to make.
fn resolve_until_choice(runner: &mut GameRunner) {
    for _ in 0..40 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        pass(runner);
    }
    panic!("the stack did not finish resolving");
}

fn assert_finished(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
}

struct GolemGame {
    runner: GameRunner,
    golem: ObjectId,
    strider: ObjectId,
    cloudshift: ObjectId,
}

/// P0 controls a Golem with no counters. Furnace Strider has just entered with its two oil
/// counters and the Golem's trigger is on the stack.
fn strider_entered() -> GolemGame {
    let mut scenario = base();
    let golem = scenario
        .add_creature_from_oracle(P0, "Ichorplate Golem", 2, 3, ICHORPLATE_GOLEM)
        .id();
    let strider = scenario
        .add_creature_to_hand_from_oracle(P0, "Furnace Strider", 4, 5, FURNACE_STRIDER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let _ = runner.cast(strider).commit();
    resolve_top_object(&mut runner);

    assert_eq!(runner.state().objects[&strider].zone, Zone::Battlefield);
    assert_eq!(counters(&runner, strider, oil()), 2);
    assert_eq!(runner.state().stack.len(), 1, "the Golem must trigger");
    assert_eq!(runner.state().stack[0].source_id, golem);
    GolemGame {
        runner,
        golem,
        strider,
        cloudshift,
    }
}

/// CR 603.4 + CR 608.2k: the entering creature's counters satisfy the "if", and the new counter
/// goes on that creature.
#[test]
fn ichorplate_golem_adds_a_counter_to_the_creature_that_entered_with_oil() {
    let mut game = strider_entered();
    resolve_until_choice(&mut game.runner);

    assert_finished(&game.runner);
    assert_eq!(counters(&game.runner, game.strider, oil()), 3);
    assert_eq!(counters(&game.runner, game.golem, oil()), 0);
}

/// CR 603.3b: P0 orders the two triggers. Each puts one counter on the Strider either way.
#[test]
fn two_ichorplate_golems_each_add_a_counter_in_either_order() {
    for second_golem_first in [false, true] {
        let mut scenario = base();
        let golems = [(); 2].map(|()| {
            scenario
                .add_creature_from_oracle(P0, "Ichorplate Golem", 2, 3, ICHORPLATE_GOLEM)
                .id()
        });
        let strider = scenario
            .add_creature_to_hand_from_oracle(P0, "Furnace Strider", 4, 5, FURNACE_STRIDER)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();

        let _ = runner.cast(strider).commit();
        resolve_top_object(&mut runner);

        let WaitingFor::OrderTriggers { player, triggers } = runner.state().waiting_for.clone()
        else {
            panic!("expected an order, got {:?}", runner.state().waiting_for);
        };
        assert_eq!(player, P0);
        assert_eq!(triggers.len(), 2);
        let index_of = |golem: ObjectId| {
            triggers
                .iter()
                .position(|trigger| trigger.source_id == golem)
                .expect("each Golem triggered")
        };
        // The first one placed resolves last.
        let [last, first] = if second_golem_first {
            golems
        } else {
            [golems[1], golems[0]]
        };
        runner
            .act(GameAction::OrderTriggers {
                order: vec![index_of(last), index_of(first)],
            })
            .expect("order the triggers");
        assert_eq!(runner.state().stack.len(), 2);
        assert_eq!(runner.state().stack[0].source_id, last);
        assert_eq!(runner.state().stack[1].source_id, first);
        assert_eq!(counters(&runner, strider, oil()), 2);

        resolve_top_object(&mut runner);
        assert_eq!(counters(&runner, strider, oil()), 3);
        resolve_until_choice(&mut runner);

        assert_finished(&runner);
        assert_eq!(counters(&runner, strider, oil()), 4);
        for golem in golems {
            assert_eq!(counters(&runner, golem, oil()), 0);
        }
    }
}

/// CR 603.4: the Golem's own oil counter doesn't satisfy the "if". Ruling: "If it doesn't, the
/// ability won't trigger at all."
#[test]
fn ichorplate_golem_does_not_trigger_for_a_creature_without_oil() {
    let mut scenario = base();
    let golem = scenario
        .add_creature_from_oracle(P0, "Ichorplate Golem", 2, 3, ICHORPLATE_GOLEM)
        .id();
    scenario.with_counter(golem, oil(), 1);
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let _ = runner.cast(bears).commit();
    resolve_top_object(&mut runner);

    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_finished(&runner);
    assert_eq!(counters(&runner, bears, oil()), 0);
    assert_eq!(counters(&runner, golem, oil()), 1);
}

/// CR 603.4: the "if" is checked again on resolution. Ruling: "If the creature has no oil
/// counters on it at that time, the ability will do nothing."
#[test]
fn ichorplate_golem_checks_the_creatures_oil_again_on_resolution() {
    let mut game = strider_entered();
    for _ in 0..2 {
        game.runner
            .act(GameAction::ActivateAbility {
                source_id: game.strider,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Furnace Strider's ability can be activated");
        assert!(
            matches!(
                game.runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "expected a target choice, got {:?}",
            game.runner.state().waiting_for
        );
        game.runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(game.strider)),
            })
            .expect("Furnace Strider is a legal target");
    }
    assert_eq!(counters(&game.runner, game.strider, oil()), 0);
    assert_eq!(
        game.runner.state().stack.len(),
        3,
        "the trigger must still be under both activations"
    );
    resolve_until_choice(&mut game.runner);

    assert_finished(&game.runner);
    assert_eq!(counters(&game.runner, game.strider, oil()), 0);
    assert_eq!(counters(&game.runner, game.golem, oil()), 0);
}

/// CR 400.7: the returned Strider is a new object. It enters with two counters and gets one from
/// its own trigger, but none from the trigger about the Strider that left.
#[test]
fn ichorplate_golem_ignores_a_creature_that_left_and_returned() {
    let mut game = strider_entered();
    let _ = game
        .runner
        .cast(game.cloudshift)
        .target_object(game.strider)
        .commit();
    resolve_top_object(&mut game.runner);

    assert_eq!(
        game.runner.state().objects[&game.strider].zone,
        Zone::Battlefield
    );
    assert_eq!(counters(&game.runner, game.strider, oil()), 2);
    assert_eq!(
        game.runner.state().stack.len(),
        2,
        "the returned Strider must trigger the Golem again"
    );
    resolve_until_choice(&mut game.runner);

    assert_finished(&game.runner);
    assert_eq!(counters(&game.runner, game.strider, oil()), 3);
    assert_eq!(counters(&game.runner, game.golem, oil()), 0);
}

/// CR 608.2k: X counts every counter on the attacker, the new +1/+1 counter included.
#[test]
fn spider_man_noir_surveils_for_the_counters_on_the_attacker() {
    let mut scenario = base();
    let noir = scenario
        .add_creature_from_oracle(P0, "Spider-Man Noir", 4, 4, SPIDER_MAN_NOIR)
        .as_legendary()
        .with_plus_counters(1)
        .id();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_plus_counters(1)
        .id();
    scenario.with_counter(bears, charge(), 1);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("Grizzly Bears can attack alone");
    resolve_until_choice(&mut runner);

    let WaitingFor::SurveilChoice { player, cards } = runner.state().waiting_for.clone() else {
        panic!("expected surveil, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 3);
    // CR 701.25a: keep one card on top; the other two go to the graveyard.
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards[2]],
        })
        .expect("any of the cards can be kept");
    resolve_until_choice(&mut runner);

    assert_finished(&runner);
    assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&cards[1]].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&cards[2]].zone, Zone::Library);
    assert_eq!(counters(&runner, bears, CounterType::Plus1Plus1), 2);
    assert_eq!(counters(&runner, bears, charge()), 1);
    assert_eq!(counters(&runner, noir, CounterType::Plus1Plus1), 1);
}

/// CR 400.7 + CR 608.2h: the returned Strider is a new object, so X is the one counter the
/// attacker last had, and the new Strider gets no counter.
#[test]
fn spider_man_noir_reads_the_last_counters_of_an_attacker_that_left_and_returned() {
    let mut scenario = base();
    scenario
        .add_creature_from_oracle(P0, "Spider-Man Noir", 4, 4, SPIDER_MAN_NOIR)
        .as_legendary();
    let strider = scenario
        .add_creature_from_oracle(P0, "Furnace Strider", 4, 5, FURNACE_STRIDER)
        .id();
    scenario.with_counter(strider, oil(), 1);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    assert_eq!(counters(&runner, strider, oil()), 1);
    runner
        .declare_attackers(&[(strider, AttackTarget::Player(P1))])
        .expect("Furnace Strider can attack alone");
    let attacked_as = runner.state().objects[&strider].incarnation;
    let _ = runner.cast(cloudshift).target_object(strider).commit();
    resolve_top_object(&mut runner);

    assert_eq!(runner.state().objects[&strider].zone, Zone::Battlefield);
    assert_ne!(runner.state().objects[&strider].incarnation, attacked_as);
    assert_eq!(counters(&runner, strider, oil()), 2);
    assert_eq!(runner.state().stack.len(), 1, "Noir's trigger still waits");
    resolve_until_choice(&mut runner);

    let WaitingFor::SurveilChoice { player, cards } = runner.state().waiting_for.clone() else {
        panic!("expected surveil, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 1);
    runner
        .act(GameAction::SelectCards { cards })
        .expect("the card can be kept");
    resolve_until_choice(&mut runner);

    assert_finished(&runner);
    assert_eq!(counters(&runner, strider, oil()), 2);
    assert_eq!(counters(&runner, strider, CounterType::Plus1Plus1), 0);
}

/// CR 603.10a: the count is the dead creature's last counters, of any kind. Ruling: "You lose
/// only 2 life when Cleopatra's last ability resolves regardless of how many counters the
/// legendary creature that died had on it."
#[test]
fn cleopatra_draws_for_the_counters_on_the_creature_that_died() {
    let mut scenario = base();
    scenario
        .add_creature_from_oracle(P0, "Cleopatra, Exiled Pharaoh", 2, 4, CLEOPATRA)
        .as_legendary()
        .with_plus_counters(1);
    let isamaru = scenario
        .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary()
        .with_plus_counters(1)
        .id();
    scenario.with_counter(isamaru, charge(), 1);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(murder).target_object(isamaru).resolve();

    outcome.assert_zone(&[isamaru], Zone::Graveyard);
    outcome.assert_hand_drawn(P0, 2);
    outcome.assert_life_delta(P0, -2);
    assert_finished(&runner);
}

/// CR 603.10a: The Ooze looks at the creature as it last existed on the battlefield. Ruling: "if
/// there are three +1/+1 counters on a creature and it gets four -1/-1 counters, you'll get three
/// Mutagen tokens."
#[test]
fn the_ooze_counts_counters_that_minus_counters_would_cancel() {
    let mut scenario = base();
    scenario
        .add_artifact_from_oracle(P0, "The Ooze", THE_OOZE)
        .as_legendary();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_plus_counters(3)
        .id();
    let zenith = scenario
        .add_spell_to_hand_from_oracle(P0, "Black Sun's Zenith", false, BLACK_SUNS_ZENITH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Black, ManaCostShard::Black],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        (0..7)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    let outcome = runner.cast(zenith).x(5).resolve();

    outcome.assert_zone(&[bears], Zone::Graveyard);
    let tokens = outcome
        .state()
        .objects
        .values()
        .filter(|object| {
            object.is_token
                && object.name == "Mutagen Token"
                && object.controller == P0
                && object.zone == Zone::Battlefield
        })
        .count();
    assert_eq!(tokens, 3);
    assert_finished(&runner);
}
