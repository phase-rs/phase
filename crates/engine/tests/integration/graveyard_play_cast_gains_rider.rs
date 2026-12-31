//! CR 611.3d: "If you do, it gains …" on a once-per-turn graveyard play/cast
//! permission (Serra Paragon). The card played or cast
//! through the permission gains the ability; nothing else does.

use super::blitz_em_dash_graveyard_cast::{add_mana, offered_cast};
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0};
use engine::types::ability::TargetFilter;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SERRA: &str = "Flying\nOnce during each of your turns, you may play a land from your graveyard or cast a permanent spell with mana value 3 or less from your graveyard. If you do, it gains \"When this permanent is put into a graveyard from the battlefield, exile it and you gain 2 life.\"";
const CRUCIBLE: &str = "You may play lands from your graveyard.";
const MULDROTHA: &str = "During each of your turns, you may play a land and cast a permanent spell of each permanent type from your graveyard. (If a card has multiple permanent types, choose one as you play it.)";
const STEAM_VENTS: &str = "({T}: Add {U} or {R}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.";
const DESTROY: &str = "Destroy target permanent.";
const BOUNCE: &str = "Return target permanent to its owner's hand.";
const COUNTER: &str = "Counter target spell.";

fn mv(card: &mut CardBuilder<'_>, generic: u32) -> ObjectId {
    card.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic,
    })
    .id()
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C", "Card D"]);
    scenario
}

fn serra(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Serra Paragon", 3, 4, SERRA)
        .id()
}

fn creature(scenario: &mut GameScenario, cost: u32) -> ObjectId {
    mv(
        &mut scenario.add_creature_to_graveyard(P0, "Bear", 2, 2),
        cost,
    )
}

fn spell(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    mv(
        &mut scenario.add_spell_to_hand_from_oracle(P0, name, true, oracle),
        0,
    )
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    add_mana(&mut runner, ManaType::Colorless, 20);
    runner
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn land_offered(runner: &GameRunner, land: ObjectId) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(
            |action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == land),
        )
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("the land play is legal");
}

/// Cast `spell` at `target` and resolve everything, triggers included.
fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).resolve();
    runner.advance_until_stack_empty();
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    runner.cast(spell).resolve();
    runner.advance_until_stack_empty();
}

#[test]
fn land_play_spends_the_shared_use_and_the_land_gains_the_trigger() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let bear = creature(&mut scenario, 3);
    let big = creature(&mut scenario, 4);
    let bolt = mv(&mut scenario.add_spell_to_graveyard(P0, "Shock", true), 1);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    assert!(land_offered(&runner, land));
    assert!(offered_cast(&runner, bear).is_some());
    assert!(offered_cast(&runner, big).is_none(), "mana value 4");
    assert!(
        offered_cast(&runner, bolt).is_none(),
        "not a permanent spell"
    );

    play_land(&mut runner, land);
    assert!(offered_cast(&runner, bear).is_none(), "the use is spent");

    let life = runner.life(P0);
    cast_at(&mut runner, destroy, land);
    assert_eq!(zone(&runner, land), Zone::Exile);
    assert_eq!(runner.life(P0), life + 2);
}

#[test]
fn cast_creature_gains_the_trigger_and_others_do_not() {
    let mut scenario = scenario();
    let paragon = serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let bystander = scenario.add_creature(P0, "Bystander", 1, 1).id();
    let hand_land = scenario.add_land_to_hand(P0, "Island").id();
    let kill: Vec<_> = (0..4)
        .map(|_| spell(&mut scenario, "Vindicate", DESTROY))
        .collect();
    let mut runner = build(scenario);
    assert!(land_offered(&runner, land));
    cast(&mut runner, bear);
    assert_eq!(zone(&runner, bear), Zone::Battlefield);
    assert!(!land_offered(&runner, land), "the use is spent");
    play_land(&mut runner, hand_land);

    let life = runner.life(P0);
    for (destroy, other) in [(kill[0], bystander), (kill[1], hand_land)] {
        cast_at(&mut runner, destroy, other);
        assert_eq!(zone(&runner, other), Zone::Graveyard);
    }
    assert_eq!(runner.life(P0), life);

    // CR 611.3d: the grant outlives Serra Paragon.
    cast_at(&mut runner, kill[2], paragon);
    assert_eq!(zone(&runner, paragon), Zone::Graveyard);
    assert_eq!(runner.life(P0), life);
    cast_at(&mut runner, kill[3], bear);
    assert_eq!(zone(&runner, bear), Zone::Exile);
    assert_eq!(runner.life(P0), life + 2);
}

#[test]
fn land_with_an_entry_prompt_keeps_the_rider() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let vents = scenario
        .add_land_to_graveyard(P0, "Steam Vents")
        .from_oracle_text(STEAM_VENTS)
        .id();
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    play_land(&mut runner, vents);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("answer the entry prompt");
    assert_eq!(zone(&runner, vents), Zone::Battlefield);
    let life = runner.life(P0);
    cast_at(&mut runner, destroy, vents);
    assert_eq!(zone(&runner, vents), Zone::Exile);
    assert_eq!(runner.life(P0), life + 2);
}

#[test]
fn bounced_permanent_loses_the_grant() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let bounce = spell(&mut scenario, "Unsummon", BOUNCE);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    cast(&mut runner, bear);
    let life = runner.life(P0);
    cast_at(&mut runner, bounce, bear);
    assert_eq!(zone(&runner, bear), Zone::Hand);
    assert_eq!(runner.life(P0), life, "a bounce is not a death");
    cast(&mut runner, bear);
    cast_at(&mut runner, destroy, bear);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert_eq!(runner.life(P0), life);
}

fn has_transient_effect_on(runner: &GameRunner, id: ObjectId) -> bool {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| effect.affected == TargetFilter::SpecificObject { id })
}

#[test]
fn countered_spell_loses_the_grant() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let counter = spell(&mut scenario, "Cancel", COUNTER);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    runner.cast(bear).commit();
    assert!(has_transient_effect_on(&runner, bear));
    cast_at(&mut runner, counter, bear);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert!(!has_transient_effect_on(&runner, bear));
    // Put the card in hand: the recast uses no graveyard permission.
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), bear, Zone::Hand, &mut events);
    cast(&mut runner, bear);
    let life = runner.life(P0);
    cast_at(&mut runner, destroy, bear);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert_eq!(runner.life(P0), life);
}

#[test]
fn use_resets_on_your_next_turn_and_is_off_on_theirs() {
    let mut scenario = scenario();
    // Defender keeps the turn walk free of an attack declaration.
    scenario
        .add_creature_from_oracle(P0, "Serra Paragon", 3, 4, SERRA)
        .defender();
    let first = scenario.add_land_to_graveyard(P0, "Forest").id();
    let flash = mv(
        scenario
            .add_creature_to_graveyard(P0, "Ambusher", 2, 2)
            .flash(),
        2,
    );
    let hand_flash = mv(scenario.add_creature_to_hand(P0, "Lurker", 2, 2).flash(), 2);
    scenario.with_library_top(engine::game::scenario::P1, &["Card E", "Card F"]);
    let mut runner = build(scenario);
    play_land(&mut runner, first);
    assert!(offered_cast(&runner, flash).is_none());

    runner.advance_to_upkeep();
    runner
        .act(GameAction::PassPriority)
        .expect("the opponent passes");
    add_mana(&mut runner, ManaType::Colorless, 2);
    assert!(offered_cast(&runner, hand_flash).is_some());
    assert!(offered_cast(&runner, flash).is_none(), "opponent's turn");

    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_to_upkeep();
    runner.advance_to_phase(Phase::PreCombatMain);
    add_mana(&mut runner, ManaType::Colorless, 2);
    assert!(offered_cast(&runner, flash).is_some());
}

/// A rider-free grant is elected first, whichever source entered first.
#[test]
fn land_play_prefers_a_rider_free_grant() {
    for (oracle, serra_first) in [
        (CRUCIBLE, true),
        (CRUCIBLE, false),
        (MULDROTHA, true),
        (MULDROTHA, false),
    ] {
        let mut scenario = scenario();
        if serra_first {
            serra(&mut scenario);
        }
        scenario.add_creature_from_oracle(P0, "Other Source", 4, 4, oracle);
        if !serra_first {
            serra(&mut scenario);
        }
        let land = scenario.add_land_to_graveyard(P0, "Forest").id();
        let bear = creature(&mut scenario, 2);
        let destroy = spell(&mut scenario, "Vindicate", DESTROY);
        let mut runner = build(scenario);
        play_land(&mut runner, land);
        assert!(offered_cast(&runner, bear).is_some(), "{oracle}");
        let life = runner.life(P0);
        cast_at(&mut runner, destroy, land);
        assert_eq!(zone(&runner, land), Zone::Graveyard, "{oracle}");
        assert_eq!(runner.life(P0), life, "{oracle}");
    }
}

#[test]
fn a_hand_land_drop_leaves_the_use_unspent() {
    let mut scenario = scenario();
    serra(&mut scenario);
    let bear = creature(&mut scenario, 2);
    let hand_land = scenario.add_land_to_hand(P0, "Island").id();
    let mut runner = build(scenario);
    play_land(&mut runner, hand_land);
    assert_eq!(zone(&runner, hand_land), Zone::Battlefield);
    assert!(offered_cast(&runner, bear).is_some());
}

#[test]
fn permission_ends_when_serra_paragon_leaves() {
    let mut scenario = scenario();
    let paragon = serra(&mut scenario);
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let bear = creature(&mut scenario, 2);
    let destroy = spell(&mut scenario, "Vindicate", DESTROY);
    let mut runner = build(scenario);
    assert!(land_offered(&runner, land));
    assert!(offered_cast(&runner, bear).is_some());
    cast_at(&mut runner, destroy, paragon);
    assert_eq!(zone(&runner, paragon), Zone::Graveyard);
    assert!(!land_offered(&runner, land));
    assert!(offered_cast(&runner, bear).is_none());
}
