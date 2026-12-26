//! "Copy each card exiled with this enchantment. You may cast any number of the copies without
//! paying their mana costs." (Arcane Bombardment, and Wizard's Spellbook on a 20)
//!
//!   - CR 707.12: a copy of a card is made in the zone the card is in, here exile, and becomes a
//!     spell only when it is cast.
//!   - CR 707.12a: the player chooses for each copy whether to cast it.
//!   - CR 704.5e: a copy that isn't cast ceases to exist.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ExileLink, ExileLinkKind, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SECOND_RITE: &str = "Hidetsugu's Second Rite";

/// Every copy of a card in the game.
fn copies(runner: &GameRunner) -> Vec<ObjectId> {
    let objects = runner.state().objects.iter();
    objects
        .filter(|(_, object)| object.is_copy)
        .map(|(id, _)| *id)
        .collect()
}

fn name(runner: &GameRunner, id: ObjectId) -> String {
    runner.state().objects[&id].name.clone()
}

/// Passes priority until the player is asked which copies to cast, and returns them.
fn offered_copies(runner: &mut GameRunner) -> Vec<ObjectId> {
    for _ in 0..8 {
        if let WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            up_to,
            ..
        } = &runner.state().waiting_for
        {
            assert_eq!((*player, *count, *up_to), (P0, cards.len(), true));
            return cards.clone();
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("no copy is offered: {:?}", runner.state().waiting_for);
}

fn choose(runner: &mut GameRunner, cards: Vec<ObjectId>) -> Vec<GameEvent> {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("choose the copies to cast")
        .events
}

fn cast_spells(events: &[GameEvent]) -> Vec<ObjectId> {
    let cast = events.iter().filter_map(|event| match event {
        GameEvent::SpellCast { object_id, .. } => Some(*object_id),
        _ => None,
    });
    cast.collect()
}

/// Passes priority until P0 has priority in the next turn's first main phase.
fn next_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..60 {
        let state = runner.state();
        if state.turn_number > turn
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("no next turn: {:?}", runner.state().waiting_for);
}

/// True Believer ("You have shroud.") on both sides leaves Second Rite without a legal target.
/// Its copy is made in exile, can't be cast, and ceases to exist.
#[test]
fn a_copy_without_a_legal_target_is_not_cast() {
    let db = shared_card_db().expect("the integration card database");
    for chosen in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 10);
        for player in [P0, P1] {
            scenario.add_real_card(player, "True Believer", Zone::Battlefield, db);
        }
        for _ in 0..3 {
            scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
            scenario.add_real_card(P0, "Island", Zone::Library, db);
        }
        scenario.add_real_card(P0, "Arcane Bombardment", Zone::Battlefield, db);
        let rite = scenario.add_real_card(P0, SECOND_RITE, Zone::Graveyard, db);
        let divination = scenario.add_real_card(P0, "Divination", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(divination).commit();

        let offered = offered_copies(&mut runner);
        assert_eq!(copies(&runner), offered);
        assert_eq!(offered.len(), 1);
        assert_eq!(name(&runner, offered[0]), SECOND_RITE);
        assert_eq!(runner.state().objects[&offered[0]].zone, Zone::Exile);
        assert_eq!(runner.state().objects[&rite].zone, Zone::Exile);

        let events = choose(&mut runner, if chosen { offered } else { Vec::new() });
        assert_eq!(cast_spells(&events), []);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(copies(&runner), []);
        let stack: Vec<_> = runner.state().stack.iter().map(|entry| entry.id).collect();
        assert_eq!(
            stack,
            [divination],
            "only the printed spell is on the stack"
        );
        assert_eq!(runner.state().objects[&rite].zone, Zone::Exile);
        assert_eq!((runner.life(P0), runner.life(P1)), (20, 10));
    }
}

/// Three turns exile Second Rite and two Shocks. On the third, P0 casts the copy of Second Rite
/// and one of Shock in either order, each with its own target, and leaves the other Shock. P1 is
/// at 12, so Second Rite deals damage only if Shock resolves first, that is, is cast last.
#[test]
fn some_of_several_copies_are_cast_in_the_chosen_order() {
    let db = shared_card_db().expect("the integration card database");
    for (order, life) in [([SECOND_RITE, "Shock"], 0), (["Shock", SECOND_RITE], 10)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 12);
        for _ in 0..3 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
            for player in [P0, P1] {
                scenario.add_real_card(player, "Island", Zone::Library, db);
            }
        }
        scenario.add_real_card(P0, "Arcane Bombardment", Zone::Battlefield, db);
        let rite = scenario.add_real_card(P0, SECOND_RITE, Zone::Graveyard, db);
        let shocks = [(); 3].map(|()| scenario.add_real_card(P0, "Shock", Zone::Hand, db));
        let mut runner = scenario.build();

        for (turn, shock) in shocks.into_iter().enumerate() {
            if turn > 0 {
                choose(&mut runner, Vec::new());
                assert_eq!(copies(&runner), [], "no copy is kept for later");
                next_turn(&mut runner);
            }
            runner.cast(shock).target_player(P0).commit();
            assert_eq!(offered_copies(&mut runner).len(), turn + 1);
        }
        let offered = offered_copies(&mut runner);
        let mut exiled = vec![rite, shocks[0], shocks[1]];
        for id in &exiled {
            assert_eq!(runner.state().objects[id].zone, Zone::Exile);
        }

        let chosen = order.map(|card| {
            let found = offered.iter().find(|id| name(&runner, **id) == card);
            *found.expect("the copy is offered")
        });
        let mut events = choose(&mut runner, chosen.to_vec());
        for copy in chosen {
            assert!(
                matches!(
                    &runner.state().waiting_for,
                    WaitingFor::TargetSelection { player: P0, pending_cast, .. }
                        if pending_cast.object_id == copy
                ),
                "{:?}",
                runner.state().waiting_for
            );
            let target = Some(TargetRef::Player(P1));
            let targeted = runner.act(GameAction::ChooseTarget { target });
            events.extend(targeted.expect("target P1").events);
        }
        assert_eq!(cast_spells(&events), chosen);
        let mut left = copies(&runner);
        left.sort();
        let mut cast = chosen.to_vec();
        cast.sort();
        assert_eq!(left, cast, "the copy that was not cast ceased to exist");

        while !runner.state().stack.is_empty() && runner.life(P1) > 0 {
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        assert_eq!(runner.life(P1), life, "{order:?}");
        exiled.retain(|id| runner.state().objects[id].zone != Zone::Exile);
        assert_eq!(exiled, [], "the cards stay in exile");
    }
}

/// CR 608.2g: the copy that waits its turn outlives every step of casting the first one, here the
/// division of Forked Bolt's damage (CR 601.2d), and a game saved at the choice of copies loads.
#[test]
fn a_copy_waits_while_the_first_one_divides_its_damage() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        for player in [P0, P1] {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    scenario.add_real_card(P0, "Arcane Bombardment", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forked Bolt", Zone::Graveyard, db);
    let shocks = [(); 2].map(|()| scenario.add_real_card(P0, "Shock", Zone::Hand, db));
    let mut runner = scenario.build();
    runner.cast(shocks[0]).target_player(P1).commit();
    offered_copies(&mut runner);
    choose(&mut runner, Vec::new());
    next_turn(&mut runner);
    runner.cast(shocks[1]).target_player(P1).commit();
    let mut offered = offered_copies(&mut runner);
    offered.sort_by_key(|id| name(&runner, *id));
    assert_eq!(name(&runner, offered[0]), "Forked Bolt");

    let saved = serde_json::to_string(runner.state()).expect("save");
    let loaded: GameState = serde_json::from_str(&saved).expect("load");
    assert_eq!(loaded.waiting_for, runner.state().waiting_for);

    choose(&mut runner, offered.clone());
    let mut events = Vec::new();
    let both = [P0, P1].map(TargetRef::Player);
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection {
                pending_cast,
                selection,
                ..
            } => GameAction::ChooseTarget {
                target: Some(if pending_cast.object_id == offered[0] {
                    both[selection.current_slot].clone()
                } else {
                    TargetRef::Player(P1)
                }),
            },
            WaitingFor::DistributeAmong { .. } => GameAction::DistributeAmong {
                distribution: both.clone().map(|target| (target, 1)).to_vec(),
            },
            WaitingFor::Priority { .. } => break,
            other => panic!("{other:?}"),
        };
        events.extend(runner.act(action).expect("cast the copies").events);
    }
    assert_eq!(cast_spells(&events), offered);
}

/// Wizard's Spellbook has the same wording on a 20. Returns the game after the first seed that
/// rolls one, and the Shock in `owner`'s graveyard that the ability targeted.
fn wizards_spellbook_on_a_20(players: u8, owner: PlayerId) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the integration card database");
    let rolled_20 = (0..400).find_map(|seed| {
        let mut scenario = GameScenario::new_n_player(players, seed);
        scenario.at_phase(Phase::PreCombatMain);
        let book = scenario.add_real_card(P0, "Wizard's Spellbook", Zone::Battlefield, db);
        let shock = scenario.add_real_card(owner, "Shock", Zone::Graveyard, db);
        let mut runner = scenario.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id: book,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Wizard's Spellbook");
        if let WaitingFor::TargetSelection { .. } = runner.state().waiting_for {
            let target = Some(TargetRef::Object(shock));
            let targeted = runner.act(GameAction::ChooseTarget { target });
            targeted.expect("target Shock");
        }
        let mut events = Vec::new();
        for _ in 0..players {
            let passed = runner.act(GameAction::PassPriority);
            events.extend(passed.expect("pass priority").events);
        }
        let on_20 = |event: &GameEvent| {
            matches!(
                event,
                GameEvent::DieRolled {
                    result: Some(20),
                    ..
                }
            )
        };
        events.iter().any(on_20).then_some((runner, shock))
    });
    rolled_20.expect("a seed that rolls a 20")
}

#[test]
fn wizards_spellbook_casts_a_copy_from_exile_on_a_20() {
    let (mut runner, shock) = wizards_spellbook_on_a_20(2, P0);

    let offered = offered_copies(&mut runner);
    assert_eq!(offered.len(), 1);
    assert_eq!(runner.state().objects[&offered[0]].zone, Zone::Exile);
    choose(&mut runner, offered.clone());
    let targeted = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target P1");
    assert_eq!(cast_spells(&targeted.events), offered);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Exile);
    assert_eq!(copies(&runner), []);
}

/// P0 leaves the game. The others go on, and no spell is cast. A copy that waited in exile ceases
/// to exist at the next check of state-based actions (CR 704.5e).
fn concede_without_a_cast(runner: &mut GameRunner) {
    let conceded = runner.act(GameAction::Concede { player_id: P0 });
    let mut events = conceded.expect("concede").events;
    for _ in 0..4 {
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            panic!("{:?}", runner.state().waiting_for);
        };
        assert_ne!(player, P0);
        let passed = runner.act(GameAction::PassPriority);
        events.extend(passed.expect("pass priority").events);
        assert_eq!(copies(runner), []);
        assert_eq!(runner.state().stack.len(), 0);
    }
    assert_eq!(cast_spells(&events), []);
}

/// CR 800.4a: P0 leaves a game of three while choosing which copies to cast. The ability had
/// targeted P1's Shock, which stays in exile. No further copy of it is made or cast for P0.
#[test]
fn a_player_who_leaves_at_the_choice_casts_no_copy() {
    let (mut runner, shock) = wizards_spellbook_on_a_20(3, P1);
    assert_eq!(offered_copies(&mut runner).len(), 1);
    concede_without_a_cast(&mut runner);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Exile);
}

/// CR 800.4a: P0 chose two copies and leaves a game of three while the first one asks for its
/// target. The second one is not cast either.
#[test]
fn a_player_who_leaves_while_casting_a_copy_casts_no_other() {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new_n_player(3, 5);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let bombardment = scenario.add_real_card(P0, "Arcane Bombardment", Zone::Battlefield, db);
    let linked = scenario.add_real_card(P0, "Shock", Zone::Exile, db);
    scenario.add_real_card(P0, "Shock", Zone::Graveyard, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().exile_links.push(ExileLink {
        source_id: bombardment,
        exiled_id: linked,
        kind: ExileLinkKind::TrackedBySource,
        supplier: None,
    });
    runner.cast(shock).target_player(P1).commit();
    let offered = offered_copies(&mut runner);
    assert_eq!(offered.len(), 2);
    choose(&mut runner, offered);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    concede_without_a_cast(&mut runner);
}
