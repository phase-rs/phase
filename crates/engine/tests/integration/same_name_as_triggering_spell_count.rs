//! The Shrine cycle (Aven, Cabal, Cephalid, Dwarven and Nantuko Shrine): each
//! counts the cards in all graveyards with the same name as the spell that
//! caused its trigger.
//!
//! CR 603.2 + CR 608.2k: "that spell" is the spell whose cast caused the
//! trigger, and "that player" is the player who cast it, whoever controls the
//! Shrine. CR 608.2h: the count is read once, as the trigger resolves, and the
//! spell's last known information names it if it has left the stack.

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const AVEN_SHRINE: (&str, &str) = ("Aven Shrine", "Whenever a player casts a spell, that player gains X life, where X is the number of cards in all graveyards with the same name as that spell.");
const CABAL_SHRINE: (&str, &str) = ("Cabal Shrine", "Whenever a player casts a spell, that player discards X cards, where X is the number of cards in all graveyards with the same name as that spell.");
const CEPHALID_SHRINE: (&str, &str) = ("Cephalid Shrine", "Whenever a player casts a spell, counter that spell unless that player pays {X}, where X is the number of cards in all graveyards with the same name as the spell.");
const DWARVEN_SHRINE: (&str, &str) = ("Dwarven Shrine", "Whenever a player casts a spell, this enchantment deals X damage to that player, where X is twice the number of cards in all graveyards with the same name as that spell.");
const NANTUKO_SHRINE: (&str, &str) = ("Nantuko Shrine", "Whenever a player casts a spell, that player creates X 1/1 green Squirrel creature tokens, where X is the number of cards in all graveyards with the same name as that spell.");

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_shrine(sc: &mut GameScenario, controller: PlayerId, (name, text): (&str, &str)) -> ObjectId {
    sc.add_enchantment_from_oracle(controller, name, text).id()
}

fn add_card(sc: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("integration card fixture");
    sc.add_real_card(player, name, zone, db)
}

/// One card named `name` in each player's graveyard, and one other card: X = 2.
fn standard_graveyards(sc: &mut GameScenario, name: &str) {
    add_card(sc, P0, name, Zone::Graveyard);
    add_card(sc, P1, name, Zone::Graveyard);
    add_card(sc, P1, "Giant Growth", Zone::Graveyard);
}

fn pool(units: &[(usize, ManaType)]) -> Vec<ManaUnit> {
    units
        .iter()
        .flat_map(|&(count, kind)| {
            (0..count).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        })
        .collect()
}

fn floating(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].mana_pool.total()
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn on_stack(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| entry.id == id)
}

/// The active player passes, so the other player holds priority.
fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    runner.act(GameAction::PassPriority).expect("pass priority");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player),
        "expected {player:?} to hold priority: {:?}",
        runner.state().waiting_for
    );
}

/// The game is P1's main phase, with P1 holding priority.
fn start_p1_turn(runner: &mut GameRunner) {
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
}

/// Passes priority until the top stack entry has left the stack or a resolution
/// asks a player something. Returns what happened.
fn resolve_top_entry(runner: &mut GameRunner) -> Vec<GameEvent> {
    let top = runner.state().stack.back().expect("a stack entry").id;
    let mut events = Vec::new();
    for _ in 0..4 {
        if !on_stack(runner, top)
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    events
}

/// Resolves the triggered ability of `shrine`, which must be on top.
fn resolve_shrine_trigger(runner: &mut GameRunner, shrine: ObjectId) -> Vec<GameEvent> {
    let top = runner.state().stack.back().expect("a stack entry");
    assert!(
        top.source_id == shrine && matches!(top.kind, StackEntryKind::TriggeredAbility { .. }),
        "the Shrine's trigger is on top of the stack: {top:?}"
    );
    resolve_top_entry(runner)
}

/// No resolution is waiting on a player, and nothing is left on the stack.
fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn squirrels(runner: &GameRunner, controller: PlayerId) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.name == "Squirrel" && object.controller == controller
        })
        .collect()
}

/// CR 109.2a + CR 201.2a: both graveyards are counted, and only cards with the
/// spell's name.
#[test]
fn aven_shrine_counts_same_name_cards_in_both_graveyards() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, AVEN_SHRINE);
    standard_graveyards(&mut sc, "Grizzly Bears");
    let bears = add_card(&mut sc, P0, "Grizzly Bears", Zone::Hand);
    sc.with_mana_pool(P0, pool(&[(1, ManaType::Colorless), (1, ManaType::Green)]));
    let mut runner = sc.build();
    let before = (runner.life(P0), runner.life(P1));

    runner.cast(bears).commit();
    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(runner.life(P0), before.0 + 2);
    assert_eq!(runner.life(P1), before.1);

    resolve_top_entry(&mut runner);
    assert_eq!(zone_of(&runner, bears), Zone::Battlefield);
    assert_settled(&runner);
}

/// CR 603.2: "that player" is the caster, not Aven Shrine's controller and not
/// the active player.
#[test]
fn aven_shrine_gives_life_to_an_opposing_caster() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, AVEN_SHRINE);
    standard_graveyards(&mut sc, "Shock");
    let shock = add_card(&mut sc, P1, "Shock", Zone::Hand);
    sc.with_mana_pool(P1, pool(&[(1, ManaType::Red)]));
    let mut runner = sc.build();
    let before = (runner.life(P0), runner.life(P1));

    pass_to(&mut runner, P1);
    runner.cast(shock).target_player(P0).commit();
    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(runner.life(P1), before.1 + 2);
    assert_eq!(runner.life(P0), before.0);

    resolve_top_entry(&mut runner);
    assert_eq!(runner.life(P0), before.0 - 2, "only Shock's damage");
    assert_eq!(runner.life(P1), before.1 + 2);
    assert_settled(&runner);
}

/// CR 201.2a: with no same-named card in a graveyard X is 0. The first Shock is
/// itself the match for the second one.
#[test]
fn a_shrine_does_nothing_until_a_same_named_card_is_in_a_graveyard() {
    let shrine_result = |shrine_card, result: fn(&GameRunner) -> i64| {
        let mut sc = scenario();
        let shrine = add_shrine(&mut sc, P0, shrine_card);
        add_card(&mut sc, P0, "Giant Growth", Zone::Graveyard);
        add_card(&mut sc, P1, "Lightning Bolt", Zone::Graveyard);
        let shocks = [(); 2].map(|()| add_card(&mut sc, P0, "Shock", Zone::Hand));
        sc.with_mana_pool(P0, pool(&[(2, ManaType::Red)]));
        let mut runner = sc.build();
        shocks.map(|shock| {
            let before = result(&runner);
            runner.cast(shock).target_player(P1).commit();
            resolve_shrine_trigger(&mut runner, shrine);
            let change = result(&runner) - before;
            resolve_top_entry(&mut runner);
            assert_eq!(zone_of(&runner, shock), Zone::Graveyard);
            assert_settled(&runner);
            change
        })
    };
    assert_eq!(
        shrine_result(AVEN_SHRINE, |runner| i64::from(runner.life(P0))),
        [0, 1]
    );
    assert_eq!(
        shrine_result(NANTUKO_SHRINE, |runner| squirrels(runner, P0).len() as i64),
        [0, 1]
    );
}

/// CR 608.2h + CR 701.9a: the number of cards to discard is read once, so
/// discarding a same-named card does not raise it.
#[test]
fn cabal_shrine_caster_discards_exactly_the_count_read_on_resolution() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, CABAL_SHRINE);
    add_card(&mut sc, P0, "Shock", Zone::Graveyard);
    add_card(&mut sc, P1, "Lightning Bolt", Zone::Graveyard);
    let p0_card = add_card(&mut sc, P0, "Giant Growth", Zone::Hand);
    let shock = add_card(&mut sc, P1, "Shock", Zone::Hand);
    let second_shock = add_card(&mut sc, P1, "Shock", Zone::Hand);
    let growth = add_card(&mut sc, P1, "Giant Growth", Zone::Hand);
    let bears = add_card(&mut sc, P1, "Grizzly Bears", Zone::Hand);
    sc.with_mana_pool(P1, pool(&[(1, ManaType::Red)]));
    let mut runner = sc.build();

    pass_to(&mut runner, P1);
    runner.cast(shock).target_player(P0).commit();
    resolve_shrine_trigger(&mut runner, shrine);
    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the caster chooses what to discard: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((*player, *count), (P1, 1));
    let mut offered = cards.clone();
    offered.sort();
    assert_eq!(offered, vec![second_shock, growth, bears]);

    runner
        .act(GameAction::SelectCards {
            cards: vec![second_shock],
        })
        .expect("discard Shock");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "one card is discarded, not two: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(zone_of(&runner, second_shock), Zone::Graveyard);
    assert_eq!(zone_of(&runner, growth), Zone::Hand);
    assert_eq!(zone_of(&runner, bears), Zone::Hand);
    assert_eq!(zone_of(&runner, p0_card), Zone::Hand);

    resolve_top_entry(&mut runner);
    assert_settled(&runner);
}

/// CR 111.2: the caster creates the tokens, so they enter under the caster's
/// control.
#[test]
fn nantuko_shrine_caster_creates_the_squirrels() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, NANTUKO_SHRINE);
    standard_graveyards(&mut sc, "Shock");
    let shock = add_card(&mut sc, P1, "Shock", Zone::Hand);
    sc.with_mana_pool(P1, pool(&[(1, ManaType::Red)]));
    let mut runner = sc.build();

    pass_to(&mut runner, P1);
    runner.cast(shock).target_player(P0).commit();
    resolve_shrine_trigger(&mut runner, shrine);
    let created = squirrels(&runner, P1);
    assert_eq!(created.len(), 2);
    assert!(squirrels(&runner, P0).is_empty());
    for id in created {
        let token = &runner.state().objects[&id];
        assert_eq!(token.owner, P1);
        assert_eq!(token.power(Reader::Outside), Some(1));
        assert_eq!(token.toughness(Reader::Outside), Some(1));
        assert_eq!(token.color, vec![ManaColor::Green]);
    }

    resolve_top_entry(&mut runner);
    assert_settled(&runner);
}

/// CR 120.1 + CR 120.8: the Shrine deals twice the count to the caster, and
/// with a count of 0 it deals no damage at all.
#[test]
fn dwarven_shrine_deals_the_caster_twice_the_count() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P1, DWARVEN_SHRINE);
    standard_graveyards(&mut sc, "Grizzly Bears");
    let bears = add_card(&mut sc, P0, "Grizzly Bears", Zone::Hand);
    let bolt = add_card(&mut sc, P0, "Lightning Bolt", Zone::Hand);
    sc.with_mana_pool(
        P0,
        pool(&[
            (1, ManaType::Colorless),
            (1, ManaType::Green),
            (1, ManaType::Red),
        ]),
    );
    let mut runner = sc.build();
    let before = (runner.life(P0), runner.life(P1));
    let damage = |events: &[GameEvent]| -> Vec<(ObjectId, TargetRef, u32)> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    ..
                } => Some((*source_id, target.clone(), *amount)),
                _ => None,
            })
            .collect()
    };

    runner.cast(bears).commit();
    let events = resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(damage(&events), vec![(shrine, TargetRef::Player(P0), 4)]);
    assert_eq!(runner.life(P0), before.0 - 4);
    resolve_top_entry(&mut runner);

    runner.cast(bolt).target_player(P1).commit();
    let events = resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(damage(&events), vec![]);
    assert_eq!(runner.life(P0), before.0 - 4);
    assert_eq!(runner.life(P1), before.1);
    resolve_top_entry(&mut runner);
    assert_settled(&runner);
}

/// P1 casts Grizzly Bears into P0's Cephalid Shrine with three mana left over.
/// Checks that P1 is asked for {`x`} and answers `pay`.
fn cephalid_shrine_answer(x: usize, pay: bool) -> (GameRunner, ObjectId) {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, CEPHALID_SHRINE);
    standard_graveyards(&mut sc, if x == 0 { "Shock" } else { "Grizzly Bears" });
    let bears = add_card(&mut sc, P1, "Grizzly Bears", Zone::Hand);
    sc.with_mana_pool(P1, pool(&[(4, ManaType::Colorless), (1, ManaType::Green)]));
    let mut runner = sc.build();
    start_p1_turn(&mut runner);

    runner.cast(bears).commit();
    assert_eq!(floating(&runner, P1), 3);
    resolve_shrine_trigger(&mut runner, shrine);
    let WaitingFor::UnlessPayment { player, cost, .. } = &runner.state().waiting_for else {
        panic!(
            "the caster is asked to pay: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(
        *cost,
        AbilityCost::Mana {
            cost: ManaCost::generic(x as u32)
        }
    );
    assert_eq!(zone_of(&runner, bears), Zone::Stack);

    runner
        .act(GameAction::PayUnlessCost { pay })
        .expect("answer the unless payment");
    assert_eq!(floating(&runner, P1), if pay { 3 - x } else { 3 });
    if pay {
        assert_eq!(zone_of(&runner, bears), Zone::Stack);
        resolve_top_entry(&mut runner);
    }
    assert_settled(&runner);
    (runner, bears)
}

/// CR 118.12a: paying {X} keeps the spell, which then resolves.
#[test]
fn cephalid_shrine_paid_lets_the_spell_resolve() {
    let (runner, bears) = cephalid_shrine_answer(2, true);
    assert_eq!(zone_of(&runner, bears), Zone::Battlefield);
}

/// CR 118.12a + CR 701.6a: declining to pay {X} counters the spell.
#[test]
fn cephalid_shrine_declined_counters_the_spell() {
    let (runner, bears) = cephalid_shrine_answer(2, false);
    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
}

/// CR 118.5: {0} is not paid automatically, so the caster is still asked.
#[test]
fn cephalid_shrine_asks_for_zero_mana_without_a_match() {
    let (runner, bears) = cephalid_shrine_answer(0, true);
    assert_eq!(zone_of(&runner, bears), Zone::Battlefield);
    let (runner, bears) = cephalid_shrine_answer(0, false);
    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
}

/// CR 608.2h + CR 701.6a: a spell countered in response is itself a card in a
/// graveyard when the Shrine's trigger resolves.
#[test]
fn aven_shrine_counts_the_spell_itself_once_it_was_countered() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, AVEN_SHRINE);
    add_card(&mut sc, P1, "Grizzly Bears", Zone::Graveyard);
    add_card(&mut sc, P1, "Giant Growth", Zone::Graveyard);
    let bears = add_card(&mut sc, P0, "Grizzly Bears", Zone::Hand);
    let counterspell = add_card(&mut sc, P1, "Counterspell", Zone::Hand);
    sc.with_mana_pool(P0, pool(&[(1, ManaType::Colorless), (1, ManaType::Green)]));
    sc.with_mana_pool(P1, pool(&[(2, ManaType::Blue)]));
    let mut runner = sc.build();
    let before = (runner.life(P0), runner.life(P1));

    runner.cast(bears).commit();
    pass_to(&mut runner, P1);
    runner.cast(counterspell).target_object(bears).commit();
    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(runner.life(P1), before.1, "no Counterspell in a graveyard");
    resolve_top_entry(&mut runner);
    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
    assert_eq!(runner.life(P0), before.0);

    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(runner.life(P0), before.0 + 2);
    assert_settled(&runner);
}

/// CR 608.2h: a spell returned to hand in response still names the count through
/// its last known information, and is not itself in a graveyard.
#[test]
fn aven_shrine_remembers_the_name_of_a_spell_returned_to_hand() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, AVEN_SHRINE);
    standard_graveyards(&mut sc, "Grizzly Bears");
    let bears = add_card(&mut sc, P0, "Grizzly Bears", Zone::Hand);
    let unsubstantiate = add_card(&mut sc, P1, "Unsubstantiate", Zone::Hand);
    sc.with_mana_pool(P0, pool(&[(1, ManaType::Colorless), (1, ManaType::Green)]));
    sc.with_mana_pool(P1, pool(&[(1, ManaType::Colorless), (1, ManaType::Blue)]));
    let mut runner = sc.build();
    let before = (runner.life(P0), runner.life(P1));

    runner.cast(bears).commit();
    pass_to(&mut runner, P1);
    runner.cast(unsubstantiate).target_object(bears).commit();
    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(runner.life(P1), before.1);
    resolve_top_entry(&mut runner);
    assert_eq!(zone_of(&runner, bears), Zone::Hand);
    assert_eq!(runner.life(P0), before.0);

    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(runner.life(P0), before.0 + 2);
    assert_settled(&runner);
}

/// CR 608.2k: with two spells on the stack each trigger counts for its own
/// spell and gives the life to that spell's caster.
#[test]
fn aven_shrine_triggers_each_read_their_own_spell() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P0, AVEN_SHRINE);
    standard_graveyards(&mut sc, "Grizzly Bears");
    add_card(&mut sc, P0, "Shock", Zone::Graveyard);
    let bears = add_card(&mut sc, P0, "Grizzly Bears", Zone::Hand);
    let shock = add_card(&mut sc, P1, "Shock", Zone::Hand);
    sc.with_mana_pool(P0, pool(&[(1, ManaType::Colorless), (1, ManaType::Green)]));
    sc.with_mana_pool(P1, pool(&[(1, ManaType::Red)]));
    let mut runner = sc.build();
    let before = (runner.life(P0), runner.life(P1));

    runner.cast(bears).commit();
    pass_to(&mut runner, P1);
    // Shock targets its caster, so only the Shrine changes P0's life total.
    runner.cast(shock).target_player(P1).commit();
    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (before.0, before.1 + 1),
        "Shock's trigger, with Grizzly Bears and its trigger still waiting"
    );
    resolve_top_entry(&mut runner);
    assert_eq!(runner.life(P1), before.1 - 1);

    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (before.0 + 2, before.1 - 1),
        "Grizzly Bears' trigger"
    );
    resolve_top_entry(&mut runner);
    assert_settled(&runner);
}

/// P0 casts `card` face down with exactly the {3} it costs.
fn cast_face_down(runner: &mut GameRunner, card: ObjectId) {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Willbender can be cast face down");
    if let WaitingFor::AlternativeCastChoice { .. } = runner.state().waiting_for {
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            })
            .expect("choose face down");
    }
    assert_eq!(floating(runner, P0), 0, "the face-down cast costs {{3}}");
    assert_eq!(zone_of(runner, card), Zone::Stack);
    assert!(runner.state().objects[&card].face_down);
}

/// CR 201.2a + CR 708.4: a spell cast face down has no name, so it shares none
/// with the same card in a graveyard. Cast face up, it does.
#[test]
fn aven_shrine_ignores_the_hidden_name_of_a_face_down_spell() {
    let mut sc = scenario();
    let shrine = add_shrine(&mut sc, P1, AVEN_SHRINE);
    add_card(&mut sc, P0, "Willbender", Zone::Graveyard);
    let hidden = add_card(&mut sc, P0, "Willbender", Zone::Hand);
    let open = add_card(&mut sc, P0, "Willbender", Zone::Hand);
    // Three colorless mana pay only for the face-down cast.
    sc.with_mana_pool(P0, pool(&[(3, ManaType::Colorless)]));
    let mut runner = sc.build();
    let before = runner.life(P0);

    cast_face_down(&mut runner, hidden);

    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(zone_of(&runner, hidden), Zone::Stack);
    assert_eq!(runner.life(P0), before);
    resolve_top_entry(&mut runner);
    assert_eq!(zone_of(&runner, hidden), Zone::Battlefield);
    assert!(runner.state().objects[&hidden].face_down);

    for unit in pool(&[(1, ManaType::Colorless), (1, ManaType::Blue)]) {
        let _ = runner.state_mut().add_mana_to_pool(P0, unit);
    }
    runner.cast(open).commit();
    assert_eq!(
        floating(&runner, P0),
        0,
        "the face-up cast costs {{1}}{{U}}"
    );
    assert!(!runner.state().objects[&open].face_down);
    resolve_shrine_trigger(&mut runner, shrine);
    assert_eq!(runner.life(P0), before + 1);
    resolve_top_entry(&mut runner);
    assert_eq!(zone_of(&runner, open), Zone::Battlefield);
    assert_settled(&runner);
}

/// CR 608.2h + CR 708.4: Aven Shrine asks for the name the spell had when it
/// left the stack. A countered face-down Willbender had none, although the card
/// is a face-up Willbender in the graveyard by then (CR 708.9).
#[test]
fn aven_shrine_uses_the_name_a_countered_spell_had_on_the_stack() {
    let life_gained = |face_down: bool| {
        let mut sc = scenario();
        let shrine = add_shrine(&mut sc, P1, AVEN_SHRINE);
        let willbender = add_card(&mut sc, P0, "Willbender", Zone::Hand);
        let counterspell = add_card(&mut sc, P1, "Counterspell", Zone::Hand);
        let mana = if face_down {
            pool(&[(3, ManaType::Colorless)])
        } else {
            pool(&[(1, ManaType::Colorless), (1, ManaType::Blue)])
        };
        sc.with_mana_pool(P0, mana);
        sc.with_mana_pool(P1, pool(&[(2, ManaType::Blue)]));
        let mut runner = sc.build();
        let before = (runner.life(P0), runner.life(P1));

        if face_down {
            cast_face_down(&mut runner, willbender);
        } else {
            runner.cast(willbender).commit();
            assert_eq!(floating(&runner, P0), 0, "cast for {{1}}{{U}}");
        }
        assert_eq!(runner.state().objects[&willbender].face_down, face_down);
        pass_to(&mut runner, P1);
        runner.cast(counterspell).target_object(willbender).commit();
        resolve_shrine_trigger(&mut runner, shrine);
        resolve_top_entry(&mut runner);
        let object = &runner.state().objects[&willbender];
        assert_eq!(object.zone, Zone::Graveyard);
        assert_eq!(
            (object.face_down, object.name.as_str()),
            (false, "Willbender")
        );
        assert_eq!((runner.life(P0), runner.life(P1)), before);

        resolve_shrine_trigger(&mut runner, shrine);
        assert_settled(&runner);
        assert_eq!(runner.life(P1), before.1);
        runner.life(P0) - before.0
    };
    assert_eq!(life_gained(true), 0, "the face-down spell had no name");
    assert_eq!(
        life_gained(false),
        1,
        "the countered card is the only match"
    );
}
