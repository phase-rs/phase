//! CR 101.4b: a player choosing what to keep knows what the players before them
//! kept. The engine records each answer when it is given, so the history can't
//! change when control of a kept permanent does.

use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::{PublicZoneChoice, PublicZoneObject};
use engine::types::zones::Zone;
use serde_json::Value;

use crate::support::{restore, save, shared_card_db};

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const KELDON_FIREBOMBERS: &str =
    "When this creature enters, each player sacrifices all lands they control except for three.";
const TRAGIC_ARROGANCE: &str = "For each player, you choose from among the permanents that player controls an artifact, a creature, an enchantment, and a planeswalker. Then each player sacrifices all other nonland permanents they control.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn scenario(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn permanents(scenario: &mut GameScenario, player: PlayerId, names: &[&str]) -> Vec<ObjectId> {
    names
        .iter()
        .map(|name| scenario.add_real_card(player, name, Zone::Battlefield, db()))
        .collect()
}

/// Cast the real card `name` from P0's hand, up to its first keep prompt.
fn cast_real(mut scenario: GameScenario, name: &str, mana: &[ManaType]) -> GameRunner {
    let spell = scenario.add_real_card(P0, name, Zone::Hand, db());
    let pool = mana
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    drop(runner.cast(spell).resolve());
    runner
}

/// The open prompt as `viewer`, who must be the one answering it, receives it.
#[track_caller]
fn prompt_shown_to(runner: &GameRunner, viewer: PlayerId) -> Value {
    let view = filter_state_for_viewer(runner.state(), viewer);
    assert_eq!(
        view.waiting_for.acting_player(),
        Some(viewer),
        "{:?}",
        view.waiting_for
    );
    serde_json::to_value(&view.waiting_for).expect("the prompt serializes")
}

/// The earlier answers on that prompt.
#[track_caller]
fn history_shown_to(runner: &GameRunner, viewer: PlayerId) -> Vec<PublicZoneChoice> {
    match prompt_shown_to(runner, viewer)["data"].get("prior_choices") {
        Some(choices) => serde_json::from_value(choices.clone()).expect("read the choices"),
        None => vec![],
    }
}

fn kept(player: PlayerId, id: ObjectId, name: &str) -> PublicZoneChoice {
    PublicZoneChoice {
        player,
        chosen: Some(PublicZoneObject {
            id,
            public_name: Some(name.to_string()),
        }),
    }
}

fn kept_nothing(player: PlayerId) -> PublicZoneChoice {
    PublicZoneChoice {
        player,
        chosen: None,
    }
}

fn act(runner: &mut GameRunner, action: GameAction) {
    runner.act(action).expect("the answer is accepted");
}

/// CR 104.3a + CR 800.4a: P1 keeps P0's Mountain, which Annex gives them, then
/// concedes while P2 is choosing. The Mountain goes back to P0, but P1 chose it.
#[test]
fn firebombers_still_credits_a_keeper_who_concedes_during_the_next_choice() {
    let mut scenario = scenario(3);
    // Annex attaches to the only land there is.
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_real_card(P1, "Annex", Zone::Battlefield, db());
    let p0_forest = scenario.add_basic_land(P0, ManaColor::Green);
    let p1_islands: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_basic_land(P1, ManaColor::Blue))
        .collect();
    let p2_swamps: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_basic_land(P2, ManaColor::Black))
        .collect();
    let firebombers = scenario
        .add_creature_to_hand_from_oracle(P0, "Keldon Firebombers", 3, 3, KELDON_FIREBOMBERS)
        .id();
    let mut runner = scenario.build();
    drop(runner.cast(firebombers).resolve());
    assert_eq!(runner.state().objects[&mountain].controller, P1);

    // P0 controls one land, so their pick was forced. It is still public.
    let forced = kept(P0, p0_forest, "Forest");
    assert_eq!(history_shown_to(&runner, P1), std::slice::from_ref(&forced));
    act(
        &mut runner,
        GameAction::ChooseKeptPermanents {
            kept: vec![mountain, p1_islands[0], p1_islands[1]],
        },
    );
    let expected = [
        forced,
        kept(P1, mountain, "Mountain"),
        kept(P1, p1_islands[0], "Island"),
        kept(P1, p1_islands[1], "Island"),
    ];
    assert_eq!(history_shown_to(&runner, P2), expected);

    act(&mut runner, GameAction::Concede { player_id: P1 });
    assert_eq!(
        runner.state().objects[&mountain].controller,
        P0,
        "Annex's effect ended"
    );
    assert_eq!(history_shown_to(&runner, P2), expected);

    // A save keeps the history. One written before the field existed loads too.
    let mut saved = save(&runner);
    let reloaded = GameRunner::from_state(restore(&saved).expect("the save loads"));
    assert_eq!(history_shown_to(&reloaded, P2), expected);
    let removed = saved["state"]["waiting_for"]["data"]
        .as_object_mut()
        .and_then(|data| data.remove("prior_choices"));
    assert!(removed.is_some(), "the save holds the history");
    let old = GameRunner::from_state(restore(&saved).expect("the older save loads"));
    assert_eq!(history_shown_to(&old, P2), []);

    let mut runner = reloaded;
    act(
        &mut runner,
        GameAction::ChooseKeptPermanents {
            kept: p2_swamps[1..].to_vec(),
        },
    );
    assert_eq!(
        runner.state().objects[&mountain].zone,
        Zone::Battlefield,
        "the Mountain was kept"
    );
    assert_eq!(
        runner.state().objects[&p2_swamps[0]].zone,
        Zone::Graveyard,
        "P2's fourth land was not"
    );
}

/// CR 101.4b: keeping nothing is an answer later players know too. Slaughter the
/// Strong's "any number" includes zero (CR 107.1c), and Covetous Elegy's ruling
/// lets a player choose fewer than two. A player with no creature is not asked
/// and gets no entry.
#[test]
fn keeping_nothing_is_shown_to_the_later_choosers() {
    use ManaType::{Black, Colorless, White};
    type Answer = fn(Vec<ObjectId>) -> GameAction;
    let cases: [(&str, &[ManaType], Answer); 2] = [
        ("Slaughter the Strong", &[White, White, Colorless], |kept| {
            GameAction::ChooseKeptCreatures { kept }
        }),
        (
            "Covetous Elegy",
            &[White, Black, Colorless, Colorless, Colorless, Colorless],
            |kept| GameAction::ChooseKeptPermanents { kept },
        ),
    ];
    for (name, mana, answer) in cases {
        let mut scenario = scenario(4);
        permanents(&mut scenario, P0, &["Grizzly Bears"]);
        let p2_bears = permanents(&mut scenario, P2, &["Grizzly Bears"])[0];
        permanents(&mut scenario, P3, &["Grizzly Bears"]);
        let mut runner = cast_real(scenario, name, mana);

        assert_eq!(history_shown_to(&runner, P0), [], "{name}");
        act(&mut runner, answer(vec![]));
        assert_eq!(history_shown_to(&runner, P2), [kept_nothing(P0)], "{name}");
        act(&mut runner, answer(vec![p2_bears]));
        assert_eq!(
            history_shown_to(&runner, P3),
            [kept_nothing(P0), kept(P2, p2_bears, "Grizzly Bears")],
            "{name}"
        );
    }
}

const CATACLYSM_MANA: [ManaType; 4] = [
    ManaType::White,
    ManaType::White,
    ManaType::Colorless,
    ManaType::Colorless,
];

/// Cataclysm's second player gets the first one's four picks with their own
/// four-category prompt. The client renders this same file through its prompt
/// dispatcher (`CategoryChoiceModal.test.tsx`).
#[test]
fn cataclysm_second_prompt_matches_the_client_contract() {
    let mut scenario = scenario(2);
    let p0 = permanents(
        &mut scenario,
        P0,
        &[
            "Sol Ring",
            "Grizzly Bears",
            "Glorious Anthem",
            "Mountain",
            "Ornithopter",
        ],
    );
    permanents(
        &mut scenario,
        P1,
        &[
            "Sol Ring",
            "Ornithopter",
            "Grizzly Bears",
            "Propaganda",
            "Island",
            "Forest",
        ],
    );
    let mut runner = cast_real(scenario, "Cataclysm", &CATACLYSM_MANA);
    assert_eq!(history_shown_to(&runner, P0), []);
    act(
        &mut runner,
        GameAction::SelectCategoryPermanents {
            choices: p0[..4].iter().copied().map(Some).collect(),
        },
    );

    assert_eq!(
        history_shown_to(&runner, P1),
        [
            kept(P0, p0[0], "Sol Ring"),
            kept(P0, p0[1], "Grizzly Bears"),
            kept(P0, p0[2], "Glorious Anthem"),
            kept(P0, p0[3], "Mountain"),
        ]
    );
    let contract: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/waiting_for_cataclysm_second_player.json"
    ))
    .expect("the fixture is JSON");
    let prompt = prompt_shown_to(&runner, P1);
    assert_eq!(prompt, contract, "{prompt:#}");
}

/// Forced category picks are history too, for the first seat and a later one.
/// An artifact creature that fills two categories is listed once.
#[test]
fn cataclysm_history_includes_forced_picks_once() {
    let mut scenario = scenario(4);
    let p0_ornithopter = permanents(&mut scenario, P0, &["Ornithopter"])[0];
    let p1 = permanents(&mut scenario, P1, &["Ornithopter", "Sol Ring"]);
    let p2_ornithopter = permanents(&mut scenario, P2, &["Ornithopter"])[0];
    permanents(&mut scenario, P3, &["Island", "Forest"]);
    let mut runner = cast_real(scenario, "Cataclysm", &CATACLYSM_MANA);

    let first = kept(P0, p0_ornithopter, "Ornithopter");
    assert_eq!(history_shown_to(&runner, P1), std::slice::from_ref(&first));
    act(
        &mut runner,
        GameAction::SelectCategoryPermanents {
            choices: vec![Some(p1[0]), Some(p1[0]), None, None],
        },
    );
    assert_eq!(
        history_shown_to(&runner, P3),
        [
            first,
            kept(P1, p1[0], "Ornithopter"),
            kept(P2, p2_ornithopter, "Ornithopter"),
        ]
    );
}

/// Tragic Arrogance's caster makes every choice, so no one chose before them.
#[test]
fn one_chooser_for_everyone_is_shown_no_earlier_chooser() {
    let mut scenario = scenario(2);
    let p0 = permanents(&mut scenario, P0, &["Sol Ring", "Ornithopter"]);
    permanents(&mut scenario, P1, &["Sol Ring", "Ornithopter"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Tragic Arrogance", false, TRAGIC_ARROGANCE)
        .id();
    let mut runner = scenario.build();
    drop(runner.cast(spell).resolve());
    act(
        &mut runner,
        GameAction::SelectCategoryPermanents {
            choices: vec![Some(p0[0]), Some(p0[1]), None, None],
        },
    );

    let WaitingFor::CategoryChoice {
        target_player,
        all_kept,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("P0 chooses for P1: {:?}", runner.state().waiting_for);
    };
    assert_eq!((*target_player, all_kept), (P1, &p0));
    assert_eq!(history_shown_to(&runner, P0), []);
}
