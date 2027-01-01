use crate::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{FilterProp, TypeFilter, TypedFilter};
use engine::types::card_type::Supertype;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("integration card fixture"),
    )
}

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); count]
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn assert_affinity_payment(
    runner: &mut GameRunner,
    spell: ObjectId,
    filter: TypedFilter,
    (generic, color, colored): (usize, ManaType, usize),
) {
    let pool = &runner.state().players[0].mana_pool;
    let generic_before = pool.count_color(ManaType::Colorless);
    let colored_before = pool.count_color(color);
    let commit = runner.cast(spell).commit();
    let state = commit.state();

    // CR 601.2f + CR 702.41a: each matching permanent the caster controls
    // reduces generic mana by one. The spell still owes all colored pips.
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(matches!(
        state.stack.last(),
        Some(entry) if entry.source_id == spell && matches!(entry.kind, StackEntryKind::Spell { .. })
    ));
    let pool = &state.players[0].mana_pool;
    assert_eq!(
        pool.count_color(ManaType::Colorless),
        generic_before - generic
    );
    assert_eq!(pool.count_color(color), colored_before - colored);
    assert!(state.objects[&spell]
        .keywords
        .contains(&Keyword::Affinity(filter)));
}

fn junk_winder_board(noncreature_tokens: bool) -> (GameRunner, ObjectId) {
    let mut scenario = main_phase();
    let winder = card(&mut scenario, P0, "Junk Winder", Zone::Hand);
    let raise = card(&mut scenario, P0, "Raise the Alarm", Zone::Hand);
    let opposing_raise = card(&mut scenario, P1, "Raise the Alarm", Zone::Hand);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 6));
    scenario.with_mana_pool(P0, mana(ManaType::White, 1));
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 2));
    scenario.with_mana_pool(P1, mana(ManaType::Colorless, 1));
    scenario.with_mana_pool(P1, mana(ManaType::White, 1));
    let producers = if noncreature_tokens {
        scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
        scenario.with_mana_pool(P0, mana(ManaType::Green, 1));
        Some((
            card(&mut scenario, P0, "Strike It Rich", Zone::Hand),
            card(&mut scenario, P0, "Gilded Goose", Zone::Hand),
        ))
    } else {
        card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
        None
    };

    let mut runner = scenario.build();
    if let Some((strike, goose)) = producers {
        runner.cast(strike).resolve();
        runner.cast(goose).resolve();
    }
    runner.cast(raise).resolve();
    runner
        .pass_holding_team()
        .expect("pass priority to opponent");
    runner.cast(opposing_raise).resolve();
    let state = runner.state();
    for (player, expected) in [(P0, if noncreature_tokens { 4 } else { 2 }), (P1, 2)] {
        let count = state
            .battlefield
            .iter()
            .filter(|id| {
                let object = &state.objects[*id];
                object.is_token && object.controller == player
            })
            .count();
        assert_eq!(
            count, expected,
            "token producers must resolve for {player:?}"
        );
    }
    (runner, winder)
}

#[test]
fn junk_winder_counts_treasure_food_and_soldiers() {
    let (mut runner, winder) = junk_winder_board(true);
    let treasure = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Treasure Token")
        .expect("Strike It Rich created a Treasure token");
    assert_affinity_payment(
        &mut runner,
        winder,
        TypedFilter::permanent().properties(vec![FilterProp::Token]),
        (1, ManaType::Blue, 2),
    );
    assert!(runner.state().battlefield.contains(&treasure));
}

#[test]
fn junk_winder_counts_only_its_casters_soldiers() {
    let (mut runner, winder) = junk_winder_board(false);
    assert_affinity_payment(
        &mut runner,
        winder,
        TypedFilter::permanent().properties(vec![FilterProp::Token]),
        (3, ManaType::Blue, 2),
    );
}

fn assert_banish_payment(board: &[&str], generic: usize) {
    let mut scenario = main_phase();
    let banish = card(&mut scenario, P0, "Banish to Another Universe", Zone::Hand);
    for name in board {
        card(&mut scenario, P0, name, Zone::Battlefield);
    }
    card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    card(&mut scenario, P1, "Ornithopter", Zone::Battlefield);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 4));
    scenario.with_mana_pool(P0, mana(ManaType::White, 1));
    assert_affinity_payment(
        &mut scenario.build(),
        banish,
        TypedFilter::permanent().properties(vec![FilterProp::Historic]),
        (generic, ManaType::White, 1),
    );
}

#[test]
fn banish_counts_artifacts_legendary_permanents_and_sagas() {
    assert_banish_payment(
        &[
            "Ornithopter",
            "Isamaru, Hound of Konda",
            "History of Benalia",
        ],
        1,
    );
}

#[test]
fn banish_counts_a_saga_land() {
    assert_banish_payment(&["Urza's Saga"], 3);
}

#[test]
fn banish_counts_a_legendary_artifact_once() {
    assert_banish_payment(&["Hope of Ghirapur"], 3);
}

#[test]
fn icebreaker_kraken_counts_only_controlled_snow_lands() {
    let mut scenario = main_phase();
    let kraken = card(&mut scenario, P0, "Icebreaker Kraken", Zone::Hand);
    for name in [
        "Snow-Covered Forest",
        "Snow-Covered Island",
        "Forest",
        "Arcum's Astrolabe",
    ] {
        card(&mut scenario, P0, name, Zone::Battlefield);
    }
    card(&mut scenario, P1, "Snow-Covered Forest", Zone::Battlefield);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 10));
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 2));
    assert_affinity_payment(
        &mut scenario.build(),
        kraken,
        TypedFilter::land().properties(vec![FilterProp::HasSupertype {
            value: Supertype::Snow,
        }]),
        (8, ManaType::Blue, 2),
    );
}

#[test]
fn hellspur_brute_counts_controlled_outlaws_of_different_types() {
    let mut scenario = main_phase();
    let brute = card(&mut scenario, P0, "Hellspur Brute", Zone::Hand);
    for name in ["Kitesail Freebooter", "Opposition Agent", "Grizzly Bears"] {
        card(&mut scenario, P0, name, Zone::Battlefield);
    }
    card(&mut scenario, P1, "Kitesail Freebooter", Zone::Battlefield);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 4));
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
    // CR 700.12: Each of these creature types qualifies independently.
    let outlaws = ["Assassin", "Mercenary", "Pirate", "Rogue", "Warlock"]
        .map(|name| TypeFilter::Subtype(name.into()))
        .to_vec();
    assert_affinity_payment(
        &mut scenario.build(),
        brute,
        TypedFilter::new(TypeFilter::AnyOf(outlaws)),
        (2, ManaType::Red, 1),
    );
}
