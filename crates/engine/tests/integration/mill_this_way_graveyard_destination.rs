//! CR 614.6 + CR 701.17c: a "put into a graveyard this way" consumer counts
//! only the milled cards that ACTUALLY arrived in a graveyard.
//!
//! A mill batch is published to the tracked set including the cards a
//! replacement (Rest in Peace, Leyline of the Void) sent to public exile
//! instead, because an effect that refers to a milled card finds it in the
//! public zone it went to (CR 701.17c — Locke's "cast a spell from among those
//! cards"). The destination-NAMED consumers are different: CR 614.6 says a
//! replaced event never happens, so a card exiled instead was never "put into a
//! graveyard", and the count must not include it.
//!
//! Oracle text below is verbatim from Scryfall `cards/named`.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, PtValue, QuantityExpr, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    parse_mtgjson_mana_cost, ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const DREAD_SUMMONS: &str = "Each player mills X cards. For each creature card put into a graveyard this way, you create a tapped 2/2 black Zombie creature token. (To mill a card, a player puts the top card of their library into their graveyard.)";
const COERCED_CONFESSION: &str = "Target player mills four cards. You draw a card for each creature card put into their graveyard this way.";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";

fn pool(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

/// Stage a creature card on top of `player`'s library.
fn stage_creature(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_library_top(player, "Milled Creature", false)
        .as_creature()
        .id()
}

/// Stage a noncreature card on top of `player`'s library.
fn stage_spell(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_library_top(player, "Milled Spell", false)
        .id()
}

fn zombie_tokens(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|obj| {
            obj.is_token
                && obj.controller == P0
                && obj.zone == Zone::Battlefield
                && obj.card_types.subtypes.iter().any(|s| s == "Zombie")
        })
        .count()
}

/// Dread Summons for X=2: each library holds a creature over a noncreature card,
/// so the batch is two creature cards milled. Returns the Zombie count and where
/// the milled creatures ended up.
fn dread_summons(rest_in_peace: bool) -> (usize, Vec<Zone>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dread Summons", false, DREAD_SUMMONS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Black, ManaCostShard::Black],
            generic: 0,
        })
        .id();
    if rest_in_peace {
        scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    }
    let mut creatures = Vec::new();
    for player in [P0, P1] {
        stage_spell(&mut scenario, player);
        creatures.push(stage_creature(&mut scenario, player));
    }
    scenario.with_mana_pool(P0, pool(ManaType::Black, 4));
    let mut runner = scenario.build();
    runner.cast(spell).x(2).resolve();
    let zones = creatures
        .iter()
        .map(|id| runner.state().objects[id].zone)
        .collect();
    (zombie_tokens(&runner), zones)
}

/// CR 701.17a + CR 608.2c: control — with no replacement every milled creature
/// card is put into a graveyard, so each makes a Zombie.
#[test]
fn dread_summons_makes_a_zombie_per_creature_put_into_a_graveyard() {
    let (zombies, zones) = dread_summons(false);
    assert_eq!(
        zones,
        vec![Zone::Graveyard, Zone::Graveyard],
        "reach guard: both milled creatures reached a graveyard"
    );
    assert_eq!(zombies, 2);
}

/// CR 614.6: with Rest in Peace the milled creature cards are exiled instead, so
/// none was "put into a graveyard this way" and no Zombie is created.
#[test]
fn dread_summons_under_rest_in_peace_makes_no_zombies() {
    let (zombies, zones) = dread_summons(true);
    assert_eq!(
        zones,
        vec![Zone::Exile, Zone::Exile],
        "reach guard: Rest in Peace exiled both milled creatures"
    );
    assert_eq!(zombies, 0);
}

/// Coerced Confession: the target (P1) mills four with two creatures among them.
/// Returns the cards P0 drew and where the creatures ended up.
fn coerced_confession(rest_in_peace: bool) -> (usize, Vec<Zone>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Coerced Confession", false, COERCED_CONFESSION)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::BlueBlack],
            generic: 4,
        })
        .id();
    if rest_in_peace {
        scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    }
    // P0's library must hold cards to draw.
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "Draw Fodder");
    }
    let mut creatures = Vec::new();
    for _ in 0..2 {
        stage_spell(&mut scenario, P1);
        creatures.push(stage_creature(&mut scenario, P1));
    }
    scenario.with_mana_pool(P0, pool(ManaType::Black, 5));
    let mut runner = scenario.build();
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    runner.cast(spell).target_player(P1).resolve();
    // The spell left the hand when cast; everything else in hand was drawn.
    let drawn = runner.state().players[P0.0 as usize].hand.len() + 1 - hand_before;
    let zones = creatures
        .iter()
        .map(|id| runner.state().objects[id].zone)
        .collect();
    (drawn, zones)
}

/// CR 701.17a + CR 608.2c: control — both milled creature cards reach the
/// target's graveyard, so the controller draws two.
#[test]
fn coerced_confession_draws_per_creature_put_into_their_graveyard() {
    let (drawn, zones) = coerced_confession(false);
    assert_eq!(
        zones,
        vec![Zone::Graveyard, Zone::Graveyard],
        "reach guard: both milled creatures reached the graveyard"
    );
    assert_eq!(drawn, 2);
}

/// CR 614.6: with Rest in Peace none of the milled creature cards was put into
/// the target's graveyard, so nothing is drawn.
#[test]
fn coerced_confession_under_rest_in_peace_draws_nothing() {
    let (drawn, zones) = coerced_confession(true);
    assert_eq!(
        zones,
        vec![Zone::Exile, Zone::Exile],
        "reach guard: Rest in Peace exiled both milled creatures"
    );
    assert_eq!(drawn, 0);
}

const BRUVAC: &str = "If an opponent would mill one or more cards, they mill twice that many cards instead. (To mill a card, a player puts the top card of their library into their graveyard.)";
const WATER_CRYSTAL: &str = "Blue spells you cast cost {1} less to cast.\nIf an opponent would mill one or more cards, they mill that many cards plus four instead.\n{4}{U}{U}, {T}: Each opponent mills cards equal to the number of cards in your hand.";

/// CR 616.1 + CR 701.17a: P1 controls Bruvac and The Water Crystal, so P0's mill
/// is modified by two replacements of the same event and P0 chooses the order
/// (either order mills at least X + 4 cards). P0's library holds one creature
/// card on top of otherwise noncreature cards deep enough for either order.
/// Returns the staged creature card's id.
fn stage_order_prompt_board(scenario: &mut GameScenario, below_mill_range: usize) -> ObjectId {
    scenario.add_creature_from_oracle(P1, "Bruvac the Grandiloquent", 1, 4, BRUVAC);
    scenario.add_artifact_from_oracle(P1, "The Water Crystal", WATER_CRYSTAL);
    // Cards below the mill range, for a spell that draws afterwards.
    for _ in 0..below_mill_range {
        scenario.add_card_to_library_top(P0, "Draw Fodder");
    }
    for _ in 0..24 {
        stage_spell(scenario, P0);
    }
    let creature = stage_creature(scenario, P0);
    stage_spell(scenario, P1);
    creature
}

/// Answer the CR 616.1 order prompt, then settle to an empty stack.
fn answer_order_prompt_and_settle(runner: &mut GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                kind: ReplacementChoiceKind::Order,
                ..
            }
        ),
        "reach guard: P0 is asked to order Bruvac and The Water Crystal, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("the order choice is accepted");
    for _ in 0..50 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is legal");
            }
            ref other => panic!("unexpected decision after the order choice: {other:?}"),
        }
    }
    panic!("the spell never finished resolving");
}

/// CR 616.1 + CR 701.17a + CR 608.2c: Dread Summons X=1 with P0's mill paused on
/// the replacement order. The creature card delivered after the answer was put
/// into a graveyard this way, so exactly one Zombie is created.
#[test]
fn dread_summons_counts_a_creature_delivered_after_the_replacement_order_answer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dread Summons", false, DREAD_SUMMONS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Black, ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let creature = stage_order_prompt_board(&mut scenario, 0);
    scenario.with_mana_pool(P0, pool(ManaType::Black, 3));
    let mut runner = scenario.build();
    runner.cast(spell).x(1).resolve();
    answer_order_prompt_and_settle(&mut runner);
    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Graveyard,
        "reach guard: the creature card reached P0's graveyard"
    );
    assert_eq!(zombie_tokens(&runner), 1);
}

/// CR 616.1 + CR 701.17a + CR 608.2c: Coerced Confession targeting P0 with the
/// mill paused on the replacement order. The creature card put into P0's
/// graveyard after the answer yields exactly one draw.
#[test]
fn coerced_confession_counts_a_creature_delivered_after_the_replacement_order_answer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Coerced Confession", false, COERCED_CONFESSION)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::BlueBlack],
            generic: 4,
        })
        .id();
    let creature = stage_order_prompt_board(&mut scenario, 4);
    scenario.with_mana_pool(P0, pool(ManaType::Black, 5));
    let mut runner = scenario.build();
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    runner.cast(spell).target_player(P0).resolve();
    answer_order_prompt_and_settle(&mut runner);
    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Graveyard,
        "reach guard: the creature card reached P0's graveyard"
    );
    // The spell left the hand when cast; everything else in hand was drawn.
    let drawn = runner.state().players[P0.0 as usize].hand.len() + 1 - hand_before;
    assert_eq!(drawn, 1);
}

const SONG_OF_BLOOD: &str = "Mill four cards. Whenever a creature attacks this turn, it gets +1/+0 until end of turn for each creature card put into your graveyard this way.";
const RELENTLESS_ASSAULT: &str = "Untap all creatures that attacked this turn. After this main phase, there is an additional combat phase followed by an additional main phase.";

fn assert_song_count(runner: &GameRunner, count: i32) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let [watcher] = runner.state().delayed_triggers.as_slice() else {
        panic!("expected one Song watcher");
    };
    assert!(
        matches!(&watcher.ability.effect, Effect::Pump {
        power: PtValue::Quantity(QuantityExpr::Fixed { value }),
        target: TargetFilter::TriggeringSource, ..
    } if *value == count),
        "expected the historical count {count} and the future attacker, got {:?}",
        watcher.ability.effect
    );
}

/// Pass the attack-step priority window and decline blocks until the requested phase.
fn finish_song_combat(runner: &mut GameRunner, until: Phase) {
    for _ in 0..32 {
        if runner.state().phase == until {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            ref other => panic!("unexpected prompt on the way to {until:?}: {other:?}"),
        }
    }
    panic!("combat never advanced to {until:?}");
}

fn song_cast_and_attack(count: usize, intervening_confession: bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [a, b, spectator] = ["Grizzly Bears", "Runeclaw Bear", "Bear Cub"]
        .map(|name| scenario.add_creature(P0, name, 2, 2).id());
    let mut spell = |name, text, cost| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, false, text)
            .with_mana_cost(parse_mtgjson_mana_cost(cost))
            .id()
    };
    let song = spell("Song of Blood", SONG_OF_BLOOD, "{1}{R}");
    let confession = spell("Coerced Confession", COERCED_CONFESSION, "{4}{U/B}");
    let raise = spell(
        "Raise Dead",
        "Return target creature card from your graveyard to your hand.",
        "{B}",
    );
    let assault = spell("Relentless Assault", RELENTLESS_ASSAULT, "{2}{R}{R}");
    for _ in 0..10 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Black);
    for _ in 0..8 {
        scenario.add_land_to_library_top(P0, "Island");
    }
    scenario.add_land_to_library_top(P1, "Forest");
    let next = ["Grizzly Bears", "Runeclaw Bear", "Bear Cub"]
        .map(|name| scenario.add_creature_to_library_top(P0, name, 2, 2).id());
    let fourth = scenario.add_land_to_library_top(P0, "Island").id();
    let milled: Vec<_> = (0..4)
        .map(|index| {
            if index < count {
                scenario
                    .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
                    .id()
            } else {
                scenario.add_land_to_library_top(P0, "Forest").id()
            }
        })
        .collect();
    let mut runner = scenario.build();
    runner.cast(song).resolve();
    assert!(milled
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
    assert_eq!(runner.state().objects[&fourth].zone, Zone::Library);
    assert_song_count(&runner, count as i32);
    if intervening_confession {
        let hand = runner.state().players[0].hand.len();
        runner.cast(confession).target_player(P0).resolve();
        assert!(next
            .into_iter()
            .chain([fourth])
            .all(|id| runner.state().objects[&id].zone == Zone::Graveyard));
        assert_eq!(runner.state().players[0].hand.len(), hand - 1 + 3);
        if count > 0 {
            runner.cast(raise).target_object(milled[0]).resolve();
            assert_eq!(runner.state().objects[&milled[0]].zone, Zone::Hand);
        }
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(a, AttackTarget::Player(P1)), (b, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(runner.state().stack.len(), 2);
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.source_id == song));
    assert_ne!(runner.state().stack[0].id, runner.state().stack[1].id);
    runner.advance_until_stack_empty();
    let pumped = 2 + count as i32;
    assert_eq!(
        [a, b, spectator].map(|id| (
            runner.state().objects[&id].power(Reader::Outside),
            runner.state().objects[&id].toughness(Reader::Outside)
        )),
        [
            (Some(pumped), Some(2)),
            (Some(pumped), Some(2)),
            (Some(2), Some(2))
        ]
    );
    finish_song_combat(&mut runner, Phase::PostCombatMain);
    runner.cast(assault).resolve();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(a, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&a].power(Reader::Outside),
        Some(pumped + count as i32)
    );
    finish_song_combat(&mut runner, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().delayed_triggers.is_empty());
    assert_eq!(
        [a, b, spectator].map(|id| runner.state().objects[&id].power(Reader::Outside)),
        [Some(2); 3]
    );
}

#[test]
fn song_of_blood_counts_its_mill_on_each_attack_including_a_second_combat() {
    song_cast_and_attack(2, false);
}

#[test]
fn song_of_blood_keeps_its_count_after_another_mill_and_a_counted_card_leaves() {
    song_cast_and_attack(2, true);
}

#[test]
fn song_of_blood_keeps_zero_after_another_mill() {
    song_cast_and_attack(0, true);
}

#[test]
fn song_of_blood_counts_the_settled_mill_after_replacement_order() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let song = scenario
        .add_spell_to_hand_from_oracle(P0, "Song of Blood", false, SONG_OF_BLOOD)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{R}"))
        .id();
    let creature = stage_order_prompt_board(&mut scenario, 0);
    scenario.with_mana_pool(P0, pool(ManaType::Red, 2));
    let mut runner = scenario.build();
    runner.cast(song).resolve();
    answer_order_prompt_and_settle(&mut runner);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
    assert_song_count(&runner, 1);
}

#[test]
fn song_of_blood_excludes_a_creature_redirected_into_its_library() {
    const BLIGHTSTEEL: &str = "Trample, infect, indestructible\nIf Blightsteel Colossus would be put into a graveyard from anywhere, reveal Blightsteel Colossus and shuffle it into its owner's library instead.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let song = scenario
        .add_spell_to_hand_from_oracle(P0, "Song of Blood", false, SONG_OF_BLOOD)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{R}"))
        .id();
    let colossus = scenario
        .add_spell_to_library_top(P0, "Blightsteel Colossus", false)
        .as_creature()
        .from_oracle_text(BLIGHTSTEEL)
        .id();
    let bear = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .id();
    let lands = ["Island", "Mountain"].map(|name| scenario.add_land_to_library_top(P0, name).id());
    scenario.with_mana_pool(P0, pool(ManaType::Red, 2));
    let mut runner = scenario.build();
    runner.cast(song).resolve();
    assert_eq!(runner.state().objects[&colossus].zone, Zone::Library);
    assert!(lands
        .into_iter()
        .chain([bear])
        .all(|id| runner.state().objects[&id].zone == Zone::Graveyard));
    assert_song_count(&runner, 1);
}

#[test]
fn song_of_blood_milling_an_empty_library_keeps_zero_after_an_earlier_publication() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let song = scenario
        .add_spell_to_hand_from_oracle(P0, "Song of Blood", false, SONG_OF_BLOOD)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{R}"))
        .id();
    let confession = scenario
        .add_spell_to_hand_from_oracle(P0, "Coerced Confession", false, COERCED_CONFESSION)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{U/B}"))
        .id();
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    scenario.add_basic_land(P0, ManaColor::Blue);
    let draw = scenario.add_land_to_library_top(P0, "Island").id();
    for _ in 0..3 {
        scenario.add_land_to_library_top(P0, "Mountain");
    }
    let bear = scenario
        .add_creature_to_library_top(P0, "Runeclaw Bear", 2, 2)
        .id();
    let mut runner = scenario.build();
    runner.cast(confession).target_player(P0).resolve();
    assert!(runner.state().players[0].graveyard.contains(&bear));
    assert!(runner
        .state()
        .tracked_object_sets
        .values()
        .any(|members| members.contains(&bear)));
    assert_eq!(runner.state().objects[&draw].zone, Zone::Hand);
    assert!(runner.state().players[0].library.is_empty());
    runner.cast(song).resolve();
    assert_song_count(&runner, 0);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&attacker].power(Reader::Outside),
        Some(2)
    );
}

/// CR 616.1: The affected player orders the two count replacements. A mill of
/// one becomes six if Bruvac applies first, or ten if The Water Crystal does.
#[test]
fn bruvac_and_water_crystal_order_the_same_mill_event() {
    let db = crate::support::shared_card_db().expect("printed card fixture");
    for (first, expected) in [("Bruvac the Grandiloquent", 6), ("The Water Crystal", 10)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bruvac = scenario.add_real_card(P0, "Bruvac the Grandiloquent", Zone::Battlefield, db);
        let crystal = scenario.add_real_card(P0, "The Water Crystal", Zone::Battlefield, db);
        let held_card = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
        let library_card = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
        scenario.with_mana_pool(P0, pool(ManaType::Blue, 6));
        for _ in 0..12 {
            stage_spell(&mut scenario, P1);
        }
        let mut runner = scenario.build();
        let outcome = runner.activate(crystal, 0).resolve();
        let WaitingFor::ReplacementChoice {
            player: P1,
            kind: ReplacementChoiceKind::Order,
            candidate_count: 2,
            candidates,
            ..
        } = outcome.final_waiting_for()
        else {
            panic!(
                "expected P1's order prompt, got {:?}",
                outcome.final_waiting_for()
            );
        };
        assert_eq!(candidates.len(), 2);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == bruvac));
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == crystal));
        assert_eq!(outcome.zone_count(P1, Zone::Library), 12);
        outcome.assert_zone(&[held_card], Zone::Hand);
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_name == first)
            .expect("chosen source appears in the prompt");
        runner.act(GameAction::ChooseReplacement { index }).unwrap();
        runner.advance_until_stack_empty();

        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().players[1].graveyard.len(), expected);
        assert_eq!(runner.state().players[1].library.len(), 12 - expected);
        assert!(runner.state().players[0].library.contains(&library_card));
        assert!(runner.state().players[0].graveyard.is_empty());
    }
}
