//! CR 614.13a + CR 702.82a: what a devour creature may sacrifice when other
//! permanents enter at the same time, on printed cards. Each choice is also
//! saved, reloaded and answered there.
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use flate2::read::GzDecoder;

use crate::support::{assert_complete, p1p1, pass_until_prompt, shared_card_db};

const P2: PlayerId = PlayerId(2);

/// A three-player board. P0's mana pool pays for anything cast here. A devour creature
/// placed on the battlefield must come before the other creatures of its controller, or
/// its own choice would open.
fn board(cards: &[(PlayerId, &str, Zone)]) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ]
    .into_iter()
    .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 9])
    .collect();
    scenario.with_mana_pool(P0, mana);
    let ids = cards
        .iter()
        .map(|(player, name, zone)| scenario.add_real_card(*player, name, *zone, db))
        .collect();
    for player in [P0, P1, P2] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }
    (scenario.build(), ids)
}

fn cast(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    drop(runner.cast(spell).target_objects(targets).commit());
    pass_until_prompt(runner);
}

/// The player asked what the entering permanent devours, that permanent, and the offer.
fn devour_choice(runner: &GameRunner) -> (PlayerId, ObjectId, Vec<ObjectId>) {
    let WaitingFor::EffectZoneChoice {
        player,
        source_id,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("a devour choice, got {:?}", runner.state().waiting_for);
    };
    let mut cards = cards.clone();
    cards.sort_unstable();
    (*player, *source_id, cards)
}

fn devour(runner: &mut GameRunner, cards: &[ObjectId]) {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .expect("devour");
    pass_until_prompt(runner);
}

fn restore(saved: PersistedGameState) -> GameRunner {
    GameRunner::from_state(saved.into_game_state().expect("the save restores"))
}

/// The same game, saved and loaded.
fn reloaded(runner: &GameRunner) -> GameRunner {
    let save = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("serialize");
    restore(serde_json::from_str(&save).expect("the save decodes"))
}

fn on_battlefield(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().battlefield.contains(&id)
}

/// Nothing is left of the resolution, and a save of the game loads.
fn assert_settled(runner: &GameRunner) {
    let runner = reloaded(runner);
    let state = runner.state();
    assert_complete(state);
    assert!(state.resolving_stack_entry.is_none());
    assert!(
        state.resolution_stack.iter().next().is_none(),
        "{:?}",
        state.resolution_stack
    );
}

/// CR 614.13a: the two copies enter together, so the second can't devour the first. What
/// the first devoured is gone by then.
#[test]
fn saw_in_half_copies_do_not_devour_each_other() {
    let (mut runner, ids) = board(&[
        (P0, "Gorger Wurm", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P1, "Raging Goblin", Zone::Battlefield),
        (P0, "Saw in Half", Zone::Hand),
    ]);
    let (wurm, bears, elves) = (ids[0], ids[1], ids[2]);
    cast(&mut runner, ids[4], &[wurm]);
    let (player, first, offered) = devour_choice(&runner);
    assert_eq!((player, offered), (P0, vec![bears, elves]));
    devour(&mut runner, &[elves]);

    let (player, second, offered) = devour_choice(&runner);
    assert_ne!(first, second);
    assert!(on_battlefield(&runner, first));
    assert_eq!((player, offered), (P0, vec![bears]));
    for mut runner in [reloaded(&runner), runner] {
        assert!(
            runner
                .act(GameAction::SelectCards { cards: vec![first] })
                .is_err(),
            "the first copy can't be chosen"
        );
        devour(&mut runner, &[bears]);
        assert_settled(&runner);
        for copy in [first, second] {
            assert!(on_battlefield(&runner, copy));
            assert_eq!(p1p1(runner.state(), copy), 1);
        }
    }
}

/// The copies' controller is the destroyed creature's, not the caster, and P0's creatures
/// are never offered. The copies still can't devour each other.
#[test]
fn an_opponents_copies_do_not_devour_each_other() {
    let (mut runner, ids) = board(&[
        (P1, "Mycoloth", Zone::Battlefield),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Saw in Half", Zone::Hand),
    ]);
    cast(&mut runner, ids[3], &[ids[0]]);
    let (player, first, offered) = devour_choice(&runner);
    assert_eq!((player, offered), (P1, vec![ids[1]]));
    devour(&mut runner, &[]);
    let (player, second, offered) = devour_choice(&runner);
    assert_eq!((player, offered), (P1, vec![ids[1]]));
    devour(&mut runner, &[ids[1]]);
    assert_eq!(p1p1(runner.state(), first), 0);
    assert_eq!(p1p1(runner.state(), second), 2);
    assert_settled(&runner);
}

/// Twinflame copies two different creatures, so the copies aren't one batch of tokens.
/// They still enter together, and both originals may be devoured.
#[test]
fn twinflame_copies_of_two_creatures_do_not_devour_each_other() {
    let (mut runner, ids) = board(&[
        (P0, "Gorger Wurm", Zone::Battlefield),
        (P0, "Mycoloth", Zone::Hand),
        (P0, "Twinflame", Zone::Hand),
    ]);
    let (wurm, mycoloth) = (ids[0], ids[1]);
    cast(&mut runner, mycoloth, &[]);
    assert_eq!(devour_choice(&runner), (P0, mycoloth, vec![wurm]));
    devour(&mut runner, &[]);
    cast(&mut runner, ids[2], &[wurm, mycoloth]);

    let (_, first, offered) = devour_choice(&runner);
    assert_eq!(offered, [wurm, mycoloth]);
    devour(&mut runner, &[wurm]);
    let (_, second, offered) = devour_choice(&runner);
    assert!(on_battlefield(&runner, first));
    assert_eq!(offered, [mycoloth]);
    devour(&mut runner, &[mycoloth]);
    assert_eq!(p1p1(runner.state(), first), 1);
    assert_eq!(p1p1(runner.state(), second), 2);
    assert_settled(&runner);
}

/// CR 614.1a: Chatterfang adds a Squirrel to the same event, so the copy can't devour it.
#[test]
fn a_copy_does_not_devour_a_token_added_to_its_event() {
    let (mut runner, ids) = board(&[
        (P0, "Gorger Wurm", Zone::Battlefield),
        (P0, "Chatterfang, Squirrel General", Zone::Battlefield),
        (P0, "Saw in Half", Zone::Hand),
    ]);
    let chatterfang = ids[1];
    cast(&mut runner, ids[2], &[ids[0]]);
    for _ in 0..2 {
        let (_, _, offered) = devour_choice(&runner);
        assert_eq!(offered, [chatterfang]);
        devour(&mut runner, &[]);
    }
    let squirrels = runner.state().battlefield.iter().filter(|id| {
        let object = &runner.state().objects[*id];
        object.is_token && object.name == "Squirrel"
    });
    assert_eq!(squirrels.count(), 2);
    assert_settled(&runner);
}

/// The opponent's Kalitas makes a Zombie while the first copy devours a creature. Those
/// tokens are another event's, and the second copy still can't devour the first.
#[test]
fn tokens_made_by_the_first_choice_do_not_hide_the_first_copy() {
    let (mut runner, ids) = board(&[
        (P0, "Gorger Wurm", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Llanowar Elves", Zone::Battlefield),
        (P0, "Parallel Lives", Zone::Battlefield),
        (P1, "Kalitas, Traitor of Ghet", Zone::Battlefield),
        (P0, "Cackling Counterpart", Zone::Hand),
    ]);
    let (wurm, bears, elves) = (ids[0], ids[1], ids[2]);
    cast(&mut runner, ids[5], &[wurm]);
    devour(&mut runner, &[elves]);
    assert_eq!(runner.state().objects[&elves].zone, Zone::Exile);
    let zombies = runner.state().battlefield.iter().filter(|id| {
        let object = &runner.state().objects[*id];
        object.is_token && object.controller == P1
    });
    assert_eq!(zombies.count(), 1, "one for the Elves");
    let (_, _, offered) = devour_choice(&reloaded(&runner));
    assert_eq!(offered, [wurm, bears]);
    devour(&mut runner, &[]);
    assert_settled(&runner);
}

/// A player who leaves at the second copy's choice doesn't bring the first copy back into
/// it.
#[test]
fn a_departure_keeps_the_first_copy_out_of_the_choice() {
    let (mut runner, ids) = board(&[
        (P0, "Gorger Wurm", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Saw in Half", Zone::Hand),
    ]);
    cast(&mut runner, ids[2], &[ids[0]]);
    devour(&mut runner, &[]);
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("concede");
    let (_, _, offered) = devour_choice(&runner);
    assert_eq!(offered, [ids[1]]);
    devour(&mut runner, &[ids[1]]);
    assert_settled(&runner);
}

/// CR 701.40a + CR 708.3: a manifested or cloaked card is turned face down before it
/// enters, so it has no devour. Nothing is asked and nothing is left unfinished.
#[test]
fn a_face_down_devour_creature_enters_without_a_choice() {
    for (spell, count) in [("Soul Summons", 1), ("Cryptic Coat", 2)] {
        let (mut runner, ids) = board(&[
            (P0, spell, Zone::Hand),
            (P0, "Grizzly Bears", Zone::Battlefield),
            (P0, "Voracious Dragon", Zone::Library),
        ]);
        let dragon = ids[2];
        cast(&mut runner, ids[0], &[]);
        assert!(runner.state().objects[&dragon].face_down, "{spell}");
        assert!(on_battlefield(&runner, dragon), "{spell}");
        assert_eq!(
            runner.state().battlefield.iter().count(),
            count + 1,
            "{spell}"
        );
        assert_settled(&runner);
    }
}

/// Issue 8561. CR 616.1: Thunderous Velocipede gives Bloodspore Thrinax a counter as it
/// enters, and Corpsejack Menace and Hardened Scales must be ordered for it. That question
/// comes up inside the spell's entry and must not lose the devour choice.
#[test]
fn a_counter_question_during_the_entry_keeps_the_devour_choice() {
    let (mut runner, ids) = board(&[
        (P0, "Corpsejack Menace", Zone::Battlefield),
        (P0, "Hardened Scales", Zone::Battlefield),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Thunderous Velocipede", Zone::Battlefield),
        (P0, "Bloodspore Thrinax", Zone::Hand),
    ]);
    let (corpsejack, bears, thrinax) = (ids[0], ids[2], ids[4]);
    cast(&mut runner, thrinax, &[]);
    let order = |runner: &mut GameRunner| {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("order the counter replacements");
        pass_until_prompt(runner);
    };
    // Velocipede's counter, doubled and then one more.
    let velocipede = 3;
    for (victim, devoured) in [
        (None, 0),
        // Doubled and then one more again.
        (Some(bears), 3),
        // Without Corpsejack there is nothing left to order.
        (Some(corpsejack), 2),
    ] {
        // The case with both counter questions is played on without a save.
        let next = |runner: &GameRunner| {
            if victim == Some(bears) {
                GameRunner::from_state(runner.state().clone())
            } else {
                reloaded(runner)
            }
        };
        let mut runner = next(&runner);
        order(&mut runner);
        assert_eq!(
            devour_choice(&runner),
            (P0, thrinax, vec![corpsejack, bears])
        );
        let mut runner = next(&runner);
        devour(&mut runner, victim.as_slice());
        if victim == Some(bears) {
            order(&mut runner);
        }
        assert!(on_battlefield(&runner, thrinax));
        assert!(victim.is_none_or(|victim| !on_battlefield(&runner, victim)));
        assert_eq!(p1p1(runner.state(), thrinax), velocipede + devoured);
        assert_settled(&runner);
    }
}

const SECOND_COPY_SAVE: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_153_0_devour_co_entrant/second_voracious_dragon_saw_in_half_devour.json.gz"
);

/// A save v0.153.0 wrote at the second copy's choice lists the first copy (11) among what
/// it may devour (`fixtures/legacy_saves/v0_153_0_devour_co_entrant.provenance`).
#[test]
fn a_released_save_at_the_second_copys_choice_drops_the_first_copy() {
    let (first, second, goblin) = (ObjectId(11), ObjectId(12), ObjectId(8));
    let mut saved: serde_json::Value =
        serde_json::from_reader(GzDecoder::new(SECOND_COPY_SAVE)).expect("the save is JSON");
    let offer = "/state/waiting_for/data/cards";
    assert_eq!(saved.pointer(offer), Some(&serde_json::json!([8, 11])));

    let mut runner = restore(serde_json::from_value(saved.clone()).expect("the save decodes"));
    assert_eq!(devour_choice(&runner), (P0, second, vec![goblin]));
    devour(&mut runner, &[goblin]);
    assert!(on_battlefield(&runner, first) && on_battlefield(&runner, second));
    assert_eq!(p1p1(runner.state(), second), 1);

    // Synthetic: the same save, had the first copy been the only creature on offer.
    *saved.pointer_mut(offer).unwrap() = serde_json::json!([11]);
    let mut runner = restore(serde_json::from_value(saved).expect("the save decodes"));
    assert_eq!(devour_choice(&runner), (P0, second, vec![]));
    devour(&mut runner, &[]);
    assert!(on_battlefield(&runner, first) && on_battlefield(&runner, second));
    assert_settled(&runner);
}
