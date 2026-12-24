//! CR 608.2c + CR 608.2d + CR 115.10a: a put instruction that picks members
//! of a set an earlier instruction published ("a creature card from among
//! them", "any number of creature and/or land cards from among them", "a land
//! card discarded this way") chooses from that set while the effect is
//! applied. It is not a target, and the producer's moved objects are never
//! forwarded as its pick: only the matching cards are offered, and only the
//! chosen ones move.
//!
//! Each test drives a printed card through a real public action. Before this
//! change the pick either inherited every object the producer moved (Xenagos,
//! Oblivion Sower: noncreature/nonland cards entered too), lowered to a
//! whole-set move (Lord of the Void, Aminatou's Augury, Elvish Elegy: every
//! matching card moved, no choice), or was stack-timed and moved nothing
//! (Mind Roots).

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// One `EffectZoneChoice` as it was offered.
#[derive(Debug, Clone)]
struct ZoneChoice {
    player: PlayerId,
    cards: Vec<ObjectId>,
    count: usize,
    up_to: bool,
    destination: Option<Zone>,
}

#[derive(Default)]
struct Prompts {
    optional: usize,
    zone_choices: Vec<ZoneChoice>,
}

fn mana_pool(scenario: &mut GameScenario, player: PlayerId) {
    let pool = [
        ManaType::Red,
        ManaType::Green,
        ManaType::Black,
        ManaType::Blue,
        ManaType::White,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|color| (0..8).map(move |_| ManaUnit::new(color, ObjectId(0), false, Vec::new())))
    .collect();
    scenario.with_mana_pool(player, pool);
}

/// Pass priority and answer prompts until the stack is empty: accept every
/// "you may", and answer each zone choice with `pick`.
fn settle(runner: &mut GameRunner, pick: &[ObjectId]) -> Prompts {
    let mut prompts = Prompts::default();
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return prompts,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                prompts.optional += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional effect");
            }
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                up_to,
                destination,
                ..
            } => {
                prompts.zone_choices.push(ZoneChoice {
                    player,
                    cards,
                    count,
                    up_to,
                    destination,
                });
                runner
                    .act(GameAction::SelectCards {
                        cards: pick.to_vec(),
                    })
                    .expect("select the chosen cards");
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("the board did not settle");
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Add real cards to `player`'s library, top-first (`add_real_card` appends to
/// the bottom).
fn library(scenario: &mut GameScenario, player: PlayerId, top_first: &[&str]) -> Vec<ObjectId> {
    let db = shared_card_db().expect("card database");
    top_first
        .iter()
        .map(|name| scenario.add_real_card(player, name, Zone::Library, db))
        .collect()
}

/// X1: Xenagos, the Reveler's −6, "Exile the top seven cards of your library.
/// You may put any number of creature and/or land cards from among them onto
/// the battlefield." offers only the exiled creature and land cards; the
/// chosen ones enter and everything else stays exiled.
#[test]
fn xenagos_minus_six_puts_only_chosen_creature_and_land_cards() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let xenagos = scenario.add_real_card(P0, "Xenagos, the Reveler", Zone::Battlefield, db);
    let lib = library(
        &mut scenario,
        P0,
        &[
            "Sol Ring",
            "Mountain",
            "Llanowar Elves",
            "Grizzly Bears",
            "Shatter",
            "Island",
            "Island",
            "Island",
        ],
    );
    let (sol_ring, mountain, elves, bears, shatter, island_a, island_b) =
        (lib[0], lib[1], lib[2], lib[3], lib[4], lib[5], lib[6]);
    let mut runner = scenario.build();
    {
        let object = runner.state_mut().objects.get_mut(&xenagos).unwrap();
        object.set_loyalty(Some(7));
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 7);
    }

    runner
        .act(GameAction::ActivateAbility {
            source_id: xenagos,
            ability_index: 2,
            payment_mode: Default::default(),
        })
        .expect("activate Xenagos's -6");
    let prompts = settle(&mut runner, &[bears, mountain]);

    assert_eq!(prompts.zone_choices.len(), 1, "{:?}", prompts.zone_choices);
    let choice = &prompts.zone_choices[0];
    assert!(choice.up_to, "\"any number of\"");
    assert_eq!(
        sorted(choice.cards.clone()),
        sorted(vec![mountain, elves, bears, island_a, island_b]),
        "only the exiled creature and land cards are offered"
    );
    assert_eq!(zone(&runner, bears), Zone::Battlefield, "reach guard");
    assert_eq!(zone(&runner, mountain), Zone::Battlefield);
    for card in [sol_ring, shatter, elves, island_a, island_b] {
        assert_eq!(
            zone(&runner, card),
            Zone::Exile,
            "unchosen cards stay exiled"
        );
    }
}

/// L1: Lord of the Void, "Whenever this creature deals combat damage to a
/// player, exile the top seven cards of that player's library, then put a
/// creature card from among them onto the battlefield under your control." —
/// exactly one creature card, mandatory, owned by the damaged player and
/// controlled by Lord's controller (CR 110.2a).
#[test]
fn lord_of_the_void_puts_one_chosen_opponent_creature_under_your_control() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lord = scenario.add_real_card(P0, "Lord of the Void", Zone::Battlefield, db);
    let lib = library(
        &mut scenario,
        P1,
        &[
            "Grizzly Bears",
            "Shatter",
            "Llanowar Elves",
            "Island",
            "Island",
            "Island",
            "Island",
            "Island",
        ],
    );
    let (bears, shatter, elves) = (lib[0], lib[1], lib[2]);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(lord, AttackTarget::Player(P1))])
        .expect("Lord attacks P1");
    let mut choice = None;
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                up_to,
                destination,
                ..
            } => {
                // The pick is mandatory: selecting nothing is rejected.
                assert!(
                    runner
                        .act(GameAction::SelectCards { cards: Vec::new() })
                        .is_err(),
                    "\"put a creature card\" is not optional"
                );
                choice = Some(ZoneChoice {
                    player,
                    cards,
                    count,
                    up_to,
                    destination,
                });
                runner
                    .act(GameAction::SelectCards { cards: vec![elves] })
                    .expect("select Llanowar Elves");
            }
            // Combat damage and its trigger are over.
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty()
                    && matches!(
                        runner.state().phase,
                        Phase::EndCombat | Phase::PostCombatMain
                    ) =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    let choice = choice.expect("reach guard: the combat-damage trigger offered a choice");
    assert_eq!(choice.player, P0);
    assert_eq!((choice.count, choice.up_to), (1, false));
    assert_eq!(choice.destination, Some(Zone::Battlefield));
    assert_eq!(sorted(choice.cards), sorted(vec![bears, elves]));

    let entered = &runner.state().objects[&elves];
    assert_eq!(entered.zone, Zone::Battlefield);
    assert_eq!(entered.controller, P0, "under your control");
    assert_eq!(entered.owner, P1);
    assert_eq!(
        zone(&runner, bears),
        Zone::Exile,
        "only one creature enters"
    );
    assert_eq!(zone(&runner, shatter), Zone::Exile);
}

/// AM1: Aminatou's Augury, "Exile the top eight cards of your library. You may
/// put a land card from among them onto the battlefield." — one land card,
/// chosen from the exiled lands only.
#[test]
fn aminatous_augury_puts_one_chosen_land() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let augury = scenario.add_real_card(P0, "Aminatou's Augury", Zone::Hand, db);
    let lib = library(
        &mut scenario,
        P0,
        &[
            "Mountain",
            "Grizzly Bears",
            "Forest",
            "Shatter",
            "Island",
            "Sol Ring",
            "Llanowar Elves",
            "Plains",
            "Swamp",
        ],
    );
    let lands = [lib[0], lib[2], lib[4], lib[7]];
    let forest = lib[2];
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    let _ = runner.cast(augury).commit().stop_at_optional().resolve();
    let prompts = settle(&mut runner, &[forest]);

    assert_eq!(prompts.zone_choices.len(), 1);
    let choice = &prompts.zone_choices[0];
    assert_eq!(choice.count, 1, "\"a land card\"");
    assert_eq!(
        sorted(choice.cards.clone()),
        sorted(lands.to_vec()),
        "only the exiled lands are offered"
    );
    assert_eq!(zone(&runner, forest), Zone::Battlefield, "reach guard");
    for land in lands.into_iter().filter(|&land| land != forest) {
        assert_eq!(
            zone(&runner, land),
            Zone::Exile,
            "the other lands stay exiled"
        );
    }
    assert_eq!(
        zone(&runner, lib[8]),
        Zone::Library,
        "only eight are exiled"
    );
}

/// MR1: Mind Roots, "Target player discards two cards. Put up to one land card
/// discarded this way onto the battlefield tapped under your control." — the
/// discarded land is chosen as the effect is applied (not inherited from the
/// target player); choosing none leaves it in the graveyard.
#[test]
fn mind_roots_puts_up_to_one_discarded_land_tapped_under_your_control() {
    let db = shared_card_db().expect("card database");
    for take_land in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mind_roots = scenario.add_real_card(P0, "Mind Roots", Zone::Hand, db);
        let forest = scenario.add_real_card(P1, "Forest", Zone::Hand, db);
        let shatter = scenario.add_real_card(P1, "Shatter", Zone::Hand, db);
        mana_pool(&mut scenario, P0);
        let mut runner = scenario.build();

        let _ = runner
            .cast(mind_roots)
            .target_player(P1)
            .commit()
            .stop_at_optional()
            .resolve();
        let pick = if take_land { vec![forest] } else { Vec::new() };
        let prompts = settle(&mut runner, &pick);

        assert_eq!(prompts.zone_choices.len(), 1, "take_land={take_land}");
        let choice = &prompts.zone_choices[0];
        assert!(choice.up_to, "\"up to one\"");
        assert_eq!(choice.cards, vec![forest], "only the discarded land");
        assert_eq!(zone(&runner, shatter), Zone::Graveyard);
        let land = &runner.state().objects[&forest];
        if take_land {
            assert_eq!(land.zone, Zone::Battlefield);
            assert!(land.tapped, "\"onto the battlefield tapped\"");
            assert_eq!(land.controller, P0, "under your control");
            assert_eq!(land.owner, P1);
        } else {
            assert_eq!(land.zone, Zone::Graveyard);
        }
    }
}

/// OS1: Oblivion Sower, "When you cast this spell, target opponent exiles the
/// top four cards of their library, then you may put any number of land cards
/// that player owns from exile onto the battlefield under your control." —
/// every land card that player owns in exile is offered, including one exiled
/// earlier (ruling: "regardless of how those cards were exiled"); the exiled
/// nonland cards never move.
#[test]
fn oblivion_sower_puts_chosen_lands_that_player_owns_from_exile() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sower = scenario.add_real_card(P0, "Oblivion Sower", Zone::Hand, db);
    let swamp = scenario.add_real_card(P1, "Swamp", Zone::Exile, db);
    let lib = library(
        &mut scenario,
        P1,
        &[
            "Forest",
            "Grizzly Bears",
            "Plains",
            "Shatter",
            "Island",
            "Island",
        ],
    );
    let (forest, bears, plains, shatter) = (lib[0], lib[1], lib[2], lib[3]);
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    let _ = runner
        .cast(sower)
        .target_player(P1)
        .commit()
        .stop_at_optional()
        .resolve();
    let prompts = settle(&mut runner, &[forest]);

    assert_eq!(prompts.zone_choices.len(), 1);
    let choice = &prompts.zone_choices[0];
    assert!(choice.up_to, "\"any number of\"");
    assert_eq!(
        sorted(choice.cards.clone()),
        sorted(vec![forest, swamp, plains]),
        "the land cards P1 owns in exile, the earlier Swamp included"
    );
    let entered = &runner.state().objects[&forest];
    assert_eq!(entered.zone, Zone::Battlefield, "reach guard");
    assert_eq!(entered.controller, P0);
    assert_eq!(entered.owner, P1);
    for card in [bears, shatter, plains, swamp] {
        assert_eq!(zone(&runner, card), Zone::Exile);
    }
}

/// EE1: Elvish Elegy, "Mill three cards, then each creature card in your
/// graveyard perpetually gets +1/+1. You may put an Elf or land card from among
/// the milled cards into your hand." — one chosen card goes to hand.
#[test]
fn elvish_elegy_puts_one_chosen_elf_or_land_card_into_hand() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elegy = scenario.add_real_card(P0, "Elvish Elegy", Zone::Hand, db);
    let lib = library(
        &mut scenario,
        P0,
        &["Llanowar Elves", "Forest", "Shatter", "Island", "Island"],
    );
    let (elves, forest, shatter) = (lib[0], lib[1], lib[2]);
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    let _ = runner.cast(elegy).commit().stop_at_optional().resolve();
    let prompts = settle(&mut runner, &[elves]);

    assert_eq!(prompts.optional, 1);
    assert_eq!(prompts.zone_choices.len(), 1);
    let choice = &prompts.zone_choices[0];
    assert_eq!(choice.count, 1, "\"an Elf or land card\"");
    assert_eq!(choice.destination, Some(Zone::Hand));
    assert_eq!(sorted(choice.cards.clone()), sorted(vec![elves, forest]));
    assert_eq!(zone(&runner, elves), Zone::Hand, "reach guard");
    assert_eq!(
        zone(&runner, forest),
        Zone::Graveyard,
        "the other stays milled"
    );
    assert_eq!(zone(&runner, shatter), Zone::Graveyard);
}
