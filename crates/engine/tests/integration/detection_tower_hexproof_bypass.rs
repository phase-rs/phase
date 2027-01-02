//! CR 609.4 + CR 702.11: a hexproof bypass whose subject names players as well as
//! permanents, printed as a static (Kaya, Bane of the Dead) or held until end of turn
//! (Detection Tower). Every row reads target legality from the
//! production `TargetSelection` slots or the target enumeration behind them, drives
//! the spell to resolution, or, for ward, inspects the stack after a target the
//! bypass opened is chosen.
//!
//! REVERT-FAIL: without the held branch of the bypass collector no Detection Tower row
//! offers a hexproof target; without the player half no row offers a hexproof opponent;
//! with a player half that also matches objects, `noncreature_hexproof_stays_closed`
//! offers Lotus Field.

use engine::game::keywords::has_keyword;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::static_abilities::player_has_hexproof;
use engine::game::targeting::find_legal_targets;
use engine::types::ability::{TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{HexproofFilter, Keyword};
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

// Verbatim Oracle text (MTGJSON).
const DETECTION_TOWER: &str = "{T}: Add {C}.\n{1}, {T}: Until end of turn, your opponents and creatures your opponents control with hexproof can be the targets of spells and abilities you control as though they didn't have hexproof.";
const KAYA: &str = "Your opponents and permanents your opponents control with hexproof can be the targets of spells and abilities you control as though they didn't have hexproof.\n[−3]: Exile target creature.";
const GLARING_SPOTLIGHT: &str = "Creatures your opponents control with hexproof can be the targets of spells and abilities you control as though they didn't have hexproof.\n{3}, Sacrifice this artifact: Creatures you control gain hexproof until end of turn and can't be blocked this turn.";
const NOWHERE_TO_RUN: &str = "Flash\nWhen this enchantment enters, target creature an opponent controls gets -3/-3 until end of turn.\nCreatures your opponents control can be the targets of spells and abilities as though they didn't have hexproof. Ward abilities of those creatures don't trigger.";
const WITCHBANE_ORB: &str = "When this artifact enters, destroy all Curses attached to you.\nYou have hexproof. (You can't be the target of spells or abilities your opponents control, including Aura spells.)";
const SLIPPERY_BOGLE: &str =
    "Hexproof (This creature can't be the target of spells or abilities your opponents control.)";
const SAIBA_CRYPTOMANCER: &str = "Flash\nBackup 1 (When this creature enters, put a +1/+1 counter on target creature. If that's another creature, it gains the following ability until end of turn.)\nHexproof";
const SNAKESKIN_VEIL: &str = "Put a +1/+1 counter on target creature you control. It gains hexproof until end of turn. (It can't be the target of spells or abilities your opponents control.)";
const KNIGHT_OF_GRACE: &str = "First strike (This creature deals combat damage before creatures without first strike.)\nHexproof from black (This creature can't be the target of black spells or abilities your opponents control.)\nThis creature gets +1/+0 as long as any player controls a black permanent.";
const WHITE_KNIGHT: &str = "First strike (This creature deals combat damage before creatures without first strike.)\nProtection from black (This creature can't be blocked, targeted, dealt damage, or enchanted by anything black.)";
const VEIL_OF_SUMMER: &str = "Draw a card if an opponent has cast a blue or black spell this turn. Spells you control can't be countered this turn. You and permanents you control gain hexproof from blue and from black until end of turn. (You and they can't be the targets of blue or black spells or abilities your opponents control.)";
const THOUGHT_SCOUR: &str = "Target player mills two cards.\nDraw a card.";
const MURDER: &str = "Destroy target creature.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";
const STONE_RAIN: &str = "Destroy target land.";
const BEAST_WITHIN: &str =
    "Destroy target permanent. Its controller creates a 3/3 green Beast creature token.";
const HEROS_DOWNFALL: &str = "Destroy target creature or planeswalker.";
const LOTUS_FIELD: &str = "Hexproof\nThis land enters tapped.\nWhen this land enters, sacrifice two lands.\n{T}: Add three mana of any one color.";
const SIMIC_SKY_SWALLOWER: &str =
    "Flying, trample\nShroud (This creature can't be the target of spells or abilities.)";
const TRUE_BELIEVER: &str = "You have shroud. (You can't be the target of spells or abilities.)";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const LITHOFORM_ENGINE: &str = "{2}, {T}: Copy target activated or triggered ability you control. You may choose new targets for the copy.\n{3}, {T}: Copy target instant or sorcery spell you control. You may choose new targets for the copy.\n{4}, {T}: Copy target permanent spell you control. (The copy becomes a token.)";
const WATERFALL_AERIALIST: &str = "Flying\nWard {2} (Whenever this creature becomes the target of a spell or ability an opponent controls, counter it unless that player pays {2}.)";

/// A main-phase table whose active player P0 has {1} for the Tower. Spells cost nothing.
///
/// P1 controls an ordinary creature: the engine fills a sole legal target without a
/// prompt, and the probes read the prompt.
fn table(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    for player in (0..players).map(PlayerId) {
        scenario.with_library_top(player, &["Plains", "Island", "Swamp", "Mountain", "Forest"]);
    }
    scenario.add_creature(P1, "Runeclaw Bear", 2, 2);
    scenario
}

fn tower(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_land_from_oracle(P0, "Detection Tower", DETECTION_TOWER)
        .id()
}

fn orb(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(player, "Witchbane Orb", WITCHBANE_ORB)
        .id()
}

fn bogle(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Slippery Bogle", 1, 1)
        .from_oracle_text_with_keywords(&["Hexproof"], SLIPPERY_BOGLE)
        .id()
}

fn spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    color: ManaColor,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, is_instant, oracle)
        .with_mana_cost(ManaCost::zero())
        .with_color(vec![color])
        .id()
}

fn bolt(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    spell(
        scenario,
        player,
        "Lightning Bolt",
        true,
        ManaColor::Red,
        LIGHTNING_BOLT,
    )
}

/// An empty stack alone can hide a paused resolution.
fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no prompt may be left, got {:?}",
        runner.state().waiting_for
    );
}

fn activate_tower(runner: &mut GameRunner, tower: ObjectId) {
    runner.activate(tower, 1).resolve();
    assert_settled(runner);
}

/// CR 117.3d: pass priority until `player` holds it.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            _ => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the holder passes");
            }
        }
    }
    panic!("{player:?} never received priority");
}

/// The targets the engine offers for the announced spell or ability. The
/// announcement is cancelled, so one card can probe several moments.
fn offered(runner: &mut GameRunner, announce: GameAction) -> Vec<TargetRef> {
    runner.act(announce).expect("the announcement is accepted");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1, "every probe has one target");
    let legal = target_slots[0].legal_targets.to_vec();
    runner
        .act(GameAction::CancelCast)
        .expect("the probe is cancelled");
    legal
}

fn offered_for_spell(runner: &mut GameRunner, spell: ObjectId) -> Vec<TargetRef> {
    let card_id = runner.state().objects[&spell].card_id;
    offered(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
}

fn assert_offered(legal: &[TargetRef], expected: &[TargetRef], absent: &[TargetRef]) {
    for target in expected {
        assert!(legal.contains(target), "{target:?} missing from {legal:?}");
    }
    for target in absent {
        assert!(!legal.contains(target), "{target:?} offered in {legal:?}");
    }
}

fn player(id: PlayerId) -> TargetRef {
    TargetRef::Player(id)
}

fn object(id: ObjectId) -> TargetRef {
    TargetRef::Object(id)
}

/// CR 702.11b + CR 702.11c + CR 608.2b: the hexproof opponent and the hexproof creature
/// become legal, and a spell aimed at each resolves. Ruling: neither loses hexproof.
#[test]
fn opponent_and_their_creature_can_be_targeted_and_hit() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    orb(&mut scenario, P1);
    let bogle = bogle(&mut scenario, P1);
    let first = bolt(&mut scenario, P0);
    let second = bolt(&mut scenario, P0);
    let mut runner = scenario.build();

    let before = offered_for_spell(&mut runner, first);
    assert_offered(&before, &[player(P0)], &[player(P1), object(bogle)]);

    activate_tower(&mut runner, tower);
    let after = offered_for_spell(&mut runner, first);
    assert_offered(&after, &[player(P0), player(P1), object(bogle)], &[]);
    assert!(
        player_has_hexproof(runner.state(), P1),
        "P1 keeps hexproof while it is ignored"
    );
    assert!(
        has_keyword(&runner.state().objects[&bogle], &Keyword::Hexproof),
        "Bogle keeps hexproof while it is ignored"
    );

    let outcome = runner.cast(first).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -3);
    let outcome = runner.cast(second).target_object(bogle).resolve();
    outcome.assert_zone(&[bogle], Zone::Graveyard);
    assert_settled(&runner);
}

/// CR 702.11d + CR 702.11e: "hexproof from black" on a creature is ignored too.
#[test]
fn hexproof_from_a_quality_on_a_creature_is_ignored() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let knight = scenario
        .add_creature(P1, "Knight of Grace", 2, 2)
        .from_oracle_text_with_keywords(&["First strike", "Hexproof from black"], KNIGHT_OF_GRACE)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let murder = spell(&mut scenario, P0, "Murder", true, ManaColor::Black, MURDER);
    let mut runner = scenario.build();
    let keywords = &runner.state().objects[&knight].keywords;
    assert!(
        keywords.contains(&Keyword::HexproofFrom(HexproofFilter::Color(
            ManaColor::Black
        ))) && !keywords.contains(&Keyword::Hexproof),
        "the Knight has only the qualified ability, got {keywords:?}"
    );

    let before = offered_for_spell(&mut runner, murder);
    assert_offered(&before, &[object(bears)], &[object(knight)]);

    activate_tower(&mut runner, tower);
    let outcome = runner.cast(murder).target_object(knight).resolve();
    outcome.assert_zone(&[knight], Zone::Graveyard);
    assert_settled(&runner);
}

/// CR 702.11c + CR 702.11d: "hexproof from blue" on a player is ignored too.
#[test]
fn hexproof_from_a_quality_on_a_player_is_ignored() {
    // Thought Scour targets players only, so P2 is the second legal target.
    let mut scenario = table(3);
    let tower = tower(&mut scenario);
    let veil = spell(
        &mut scenario,
        P1,
        "Veil of Summer",
        true,
        ManaColor::Green,
        VEIL_OF_SUMMER,
    );
    let scour = spell(
        &mut scenario,
        P0,
        "Thought Scour",
        true,
        ManaColor::Blue,
        THOUGHT_SCOUR,
    );
    let mut runner = scenario.build();
    pass_priority_to(&mut runner, P1);
    runner.cast(veil).resolve();
    pass_priority_to(&mut runner, P0);

    let before = offered_for_spell(&mut runner, scour);
    assert_offered(&before, &[player(P0), player(P2)], &[player(P1)]);

    activate_tower(&mut runner, tower);
    let in_graveyard = |runner: &GameRunner| {
        runner
            .state()
            .objects
            .values()
            .filter(|card| card.owner == P1 && card.zone == Zone::Graveyard)
            .count()
    };
    let milled_from = in_graveyard(&runner);
    runner.cast(scour).target_player(P1).resolve();
    assert_settled(&runner);
    assert_eq!(in_graveyard(&runner), milled_from + 2, "P1 mills two cards");
}

/// P1 gets two hexproof creatures after P0 had the chance to activate the Tower, one by
/// entering with it and one by gaining it. Returns what P0's Lightning Bolt is offered,
/// with the two creatures.
fn offered_against_later_hexproof(activate: bool) -> (Vec<TargetRef>, [ObjectId; 2]) {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let saiba = scenario
        .add_creature_to_hand(P1, "Saiba Cryptomancer", 0, 1)
        .from_oracle_text_with_keywords(&["Flash", "Backup", "Hexproof"], SAIBA_CRYPTOMANCER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let veil = spell(
        &mut scenario,
        P1,
        "Snakeskin Veil",
        true,
        ManaColor::Green,
        SNAKESKIN_VEIL,
    );
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    if activate {
        activate_tower(&mut runner, tower);
    }

    pass_priority_to(&mut runner, P1);
    runner.cast(saiba).target_object(saiba).resolve();
    assert_settled(&runner);
    pass_priority_to(&mut runner, P1);
    runner.cast(veil).target_object(bears).resolve();
    assert_settled(&runner);
    for creature in [saiba, bears] {
        let creature = &runner.state().objects[&creature];
        assert_eq!(creature.zone, Zone::Battlefield);
        assert!(
            has_keyword(creature, &Keyword::Hexproof),
            "{} has hexproof",
            creature.name
        );
    }

    pass_priority_to(&mut runner, P0);
    (offered_for_spell(&mut runner, bolt), [saiba, bears])
}

/// CR 611.2c + ruling: the affected set is not fixed at resolution.
#[test]
fn creatures_that_gain_hexproof_later_are_covered() {
    let (legal, creatures) = offered_against_later_hexproof(true);
    assert_offered(&legal, &creatures.map(object), &[]);

    let (legal, creatures) = offered_against_later_hexproof(false);
    assert_offered(&legal, &[player(P0)], &creatures.map(object));
}

/// CR 514.2: the bypass ends at cleanup.
#[test]
fn bypass_ends_with_the_turn() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    orb(&mut scenario, P1);
    let bogle = bogle(&mut scenario, P1);
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    activate_tower(&mut runner, tower);
    let this_turn = offered_for_spell(&mut runner, bolt);
    assert_offered(&this_turn, &[player(P1), object(bogle)], &[]);

    for _ in 0..40 {
        if runner.state().active_player == P1 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
        runner
            .pass_holding_team()
            .expect("the turn advances on passes alone");
    }
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    pass_priority_to(&mut runner, P0);
    let next_turn = offered_for_spell(&mut runner, bolt);
    assert_offered(&next_turn, &[player(P0)], &[player(P1), object(bogle)]);
}

/// CR 109.5 + CR 806.1: "your opponents" is every opponent of the player who activated
/// the ability, and only that player's spells benefit.
#[test]
fn every_opponent_is_covered_and_only_the_activator_benefits() {
    let mut scenario = table(3);
    let tower = tower(&mut scenario);
    orb(&mut scenario, P1);
    orb(&mut scenario, P2);
    let own = bogle(&mut scenario, P0);
    let left = bogle(&mut scenario, P1);
    let right = bogle(&mut scenario, P2);
    let mine = bolt(&mut scenario, P0);
    let theirs = bolt(&mut scenario, P2);
    let mut runner = scenario.build();
    activate_tower(&mut runner, tower);

    let legal = offered_for_spell(&mut runner, mine);
    assert_offered(
        &legal,
        &[player(P1), player(P2), object(left), object(right)],
        &[],
    );

    pass_priority_to(&mut runner, P2);
    let legal = offered_for_spell(&mut runner, theirs);
    assert_offered(
        &legal,
        &[player(P2), object(right)],
        &[player(P1), object(left), object(own)],
    );
}

/// CR 602.2b: "spells and abilities you control" covers an activated ability.
#[test]
fn activated_ability_benefits() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let bogle = bogle(&mut scenario, P1);
    let sorcerer = scenario
        .add_creature_from_oracle(P0, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
        .id();
    let mut runner = scenario.build();
    let before = offered(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: sorcerer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert_offered(&before, &[player(P0)], &[object(bogle)]);

    activate_tower(&mut runner, tower);
    let outcome = runner.activate(sorcerer, 0).target_object(bogle).resolve();
    outcome.assert_zone(&[bogle], Zone::Graveyard);
    assert_settled(&runner);
}

/// CR 113.7a + CR 611.2a: the effect does not depend on the Tower staying.
#[test]
fn bypass_outlives_the_tower() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    orb(&mut scenario, P1);
    let bogle = bogle(&mut scenario, P1);
    scenario.add_basic_land(P0, ManaColor::Red);
    let stone_rain = spell(
        &mut scenario,
        P0,
        "Stone Rain",
        false,
        ManaColor::Red,
        STONE_RAIN,
    );
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    activate_tower(&mut runner, tower);
    let outcome = runner.cast(stone_rain).target_object(tower).resolve();
    outcome.assert_zone(&[tower], Zone::Graveyard);

    let legal = offered_for_spell(&mut runner, bolt);
    assert_offered(&legal, &[player(P1), object(bogle)], &[]);
    let outcome = runner.cast(bolt).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -3);
    assert_settled(&runner);
}

/// CR 702.11b: the Tower names creatures, so a hexproof land stays illegal.
#[test]
fn noncreature_hexproof_stays_closed() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let bogle = bogle(&mut scenario, P1);
    let lotus = scenario
        .add_land(P1, "Lotus Field")
        .from_oracle_text_with_keywords(&["Hexproof"], LOTUS_FIELD)
        .id();
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let beast_within = spell(
        &mut scenario,
        P0,
        "Beast Within",
        true,
        ManaColor::Green,
        BEAST_WITHIN,
    );
    let mut runner = scenario.build();
    activate_tower(&mut runner, tower);
    let legal = offered_for_spell(&mut runner, beast_within);
    assert_offered(&legal, &[object(bogle), object(forest)], &[object(lotus)]);
}

/// CR 702.18a: shroud, on a creature or on a player, is not hexproof.
#[test]
fn shroud_stays_closed() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let bogle = bogle(&mut scenario, P1);
    let swallower = scenario
        .add_creature(P1, "Simic Sky Swallower", 6, 6)
        .from_oracle_text_with_keywords(&["Flying", "Trample", "Shroud"], SIMIC_SKY_SWALLOWER)
        .id();
    scenario.add_creature_from_oracle(P1, "True Believer", 2, 2, TRUE_BELIEVER);
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    activate_tower(&mut runner, tower);
    let legal = offered_for_spell(&mut runner, bolt);
    assert_offered(
        &legal,
        &[player(P0), object(bogle)],
        &[player(P1), object(swallower)],
    );
}

/// CR 702.16b: protection is not hexproof.
#[test]
fn protection_stays_closed() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let bogle = bogle(&mut scenario, P1);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let knight = scenario
        .add_creature(P1, "White Knight", 2, 2)
        .from_oracle_text_with_keywords(&["First strike", "Protection"], WHITE_KNIGHT)
        .id();
    let murder = spell(&mut scenario, P0, "Murder", true, ManaColor::Black, MURDER);
    let mut runner = scenario.build();
    activate_tower(&mut runner, tower);
    let legal = offered_for_spell(&mut runner, murder);
    assert_offered(&legal, &[object(bogle), object(bears)], &[object(knight)]);
}

/// CR 609.4 + CR 702.21a: the bypass applies only to choosing the target. A creature it
/// opens still becomes the target of the spell, so its ward triggers.
#[test]
fn ward_still_triggers() {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let aerialist = scenario
        .add_creature(P1, "Waterfall Aerialist", 3, 1)
        .from_oracle_text_with_keywords(&["Flying", "Ward"], WATERFALL_AERIALIST)
        .id();
    let veil = spell(
        &mut scenario,
        P1,
        "Snakeskin Veil",
        true,
        ManaColor::Green,
        SNAKESKIN_VEIL,
    );
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    pass_priority_to(&mut runner, P1);
    runner.cast(veil).target_object(aerialist).resolve();
    assert_settled(&runner);
    pass_priority_to(&mut runner, P0);

    let before = offered_for_spell(&mut runner, bolt);
    assert_offered(&before, &[player(P0)], &[object(aerialist)]);

    activate_tower(&mut runner, tower);
    let after = offered_for_spell(&mut runner, bolt);
    assert_offered(&after, &[player(P0), object(aerialist)], &[]);

    runner.cast(bolt).target_object(aerialist).commit();
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 2, "the Bolt and the ward trigger: {stack:?}");
    assert_eq!(
        stack.last().map(|entry| entry.source_id),
        Some(aerialist),
        "ward is on top"
    );
}

/// P1 controls `bogles` hexproof creatures, and P1's Veil of Summer has resolved, so a
/// player holds effects that are not hexproof bypasses. Returns the walks of the
/// transient-effect list that one enumeration for P0's Lightning Bolt makes, before and
/// after the Tower resolves.
fn transient_walks_per_enumeration(bogles: usize) -> [u64; 2] {
    let mut scenario = table(2);
    let tower = tower(&mut scenario);
    let bogles: Vec<_> = (0..bogles).map(|_| bogle(&mut scenario, P1)).collect();
    let veil = spell(
        &mut scenario,
        P1,
        "Veil of Summer",
        true,
        ManaColor::Green,
        VEIL_OF_SUMMER,
    );
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    pass_priority_to(&mut runner, P1);
    runner.cast(veil).resolve();
    pass_priority_to(&mut runner, P0);
    let player_held = runner
        .state()
        .transient_continuous_effects
        .iter()
        .filter(|effect| matches!(effect.affected, TargetFilter::SpecificPlayer { id } if id == P1))
        .count();
    assert!(player_held > 0, "Veil of Summer gives P1 an effect to walk");

    // The enumeration alone: the cast around it also derives costs and layers.
    let walks = |runner: &GameRunner| {
        let before = perf_counters::player_transient_scans();
        let legal = find_legal_targets(runner.state(), &TargetFilter::Any, P0, bolt);
        (perf_counters::player_transient_scans() - before, legal)
    };
    let (closed, legal) = walks(&runner);
    let all: Vec<_> = bogles.iter().copied().map(object).collect();
    assert_offered(&legal, &[player(P0)], &all);

    activate_tower(&mut runner, tower);
    let (open, legal) = walks(&runner);
    assert_offered(&legal, &all, &[]);
    assert_offered(&offered_for_spell(&mut runner, bolt), &all, &[]);
    [closed, open]
}

/// The bypasses players hold are discovered once per enumeration, not once per
/// candidate: 40 candidates cost the same walks as 4, with and without a live bypass.
/// Revert guard: collecting them inside `target_ignores_hexproof` adds one walk per
/// candidate.
#[test]
fn held_bypass_discovery_does_not_grow_with_candidates() {
    let few = transient_walks_per_enumeration(4);
    assert!(few.iter().all(|walks| *walks > 0), "the counter is reached");
    assert_eq!(transient_walks_per_enumeration(40), few);
}

/// P0 controls `creatures` creatures, holds the Tower's bypass, and copies Bonesplitter's
/// Equip ability with Lithoform Engine. Returns the walks of the transient-effect list
/// made while the Engine's ability resolves and offers the copy's new targets.
fn transient_walks_per_equip_retarget(creatures: usize) -> u64 {
    let mut scenario = table(2);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 3],
    );
    let tower = tower(&mut scenario);
    let bonesplitter = scenario
        .add_artifact_from_oracle(P0, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .id();
    let engine = scenario
        .add_artifact_from_oracle(P0, "Lithoform Engine", LITHOFORM_ENGINE)
        .id();
    let own: Vec<_> = (0..creatures)
        .map(|_| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id())
        .collect();
    let opposing = bogle(&mut scenario, P1);
    let mut runner = scenario.build();
    activate_tower(&mut runner, tower);

    let equip = GameAction::Equip {
        equipment_id: bonesplitter,
        target_id: own[0],
    };
    runner.act(equip.clone()).expect("Equip is announced");
    if matches!(runner.state().waiting_for, WaitingFor::EquipTarget { .. }) {
        runner.act(equip).expect("the Equip target is chosen");
    }
    let original = runner
        .state()
        .stack
        .last()
        .expect("Equip uses the stack")
        .id;
    runner
        .act(GameAction::ActivateAbility {
            source_id: engine,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Engine is activated");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(object(original)),
            })
            .expect("the Equip ability is chosen");
    }
    let copying = runner.state().stack.last().expect("the Engine's ability");
    assert_eq!(copying.source_id, engine, "the Engine's ability is on top");

    let before = perf_counters::player_transient_scans();
    runner.resolve_top();
    let walks = perf_counters::player_transient_scans() - before;

    let WaitingFor::CopyRetarget { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the Equip copy's retarget prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let [slot] = target_slots.as_slice() else {
        panic!("Equip has one target, got {target_slots:?}");
    };
    // CR 702.6a: "target creature you control". The announced creature is offered as
    // the kept target, every other one as an alternative.
    assert_eq!(slot.current, Some(object(own[0])));
    let others: Vec<_> = own[1..].iter().copied().map(object).collect();
    assert_offered(&slot.legal_alternatives, &others, &[object(opposing)]);
    walks
}

/// CR 707.10c: choosing a new target for an Equip copy reads the bypasses players hold
/// once for all creatures. Revert guard: a targeting source built for each creature adds
/// walks per creature.
#[test]
fn equip_retarget_bypass_discovery_does_not_grow_with_creatures() {
    let few = transient_walks_per_equip_retarget(4);
    assert!(few > 0, "the counter is reached");
    assert_eq!(transient_walks_per_equip_retarget(40), few);
}

/// Kaya's printed static: P0's Lightning Bolt targets P1, who has Witchbane Orb. With
/// `remove_kaya`, P1 destroys her in response. Returns P1's life change.
fn bolt_through_kaya(remove_kaya: bool) -> i32 {
    let mut scenario = table(2);
    let kaya = scenario
        .add_planeswalker_from_oracle(P0, "Kaya, Bane of the Dead", "Kaya", 7, KAYA)
        .id();
    orb(&mut scenario, P1);
    let lotus = scenario
        .add_land(P1, "Lotus Field")
        .from_oracle_text_with_keywords(&["Hexproof"], LOTUS_FIELD)
        .id();
    let beast_within = spell(
        &mut scenario,
        P0,
        "Beast Within",
        true,
        ManaColor::Green,
        BEAST_WITHIN,
    );
    let bolt = bolt(&mut scenario, P0);
    let downfall = spell(
        &mut scenario,
        P1,
        "Hero's Downfall",
        true,
        ManaColor::Black,
        HEROS_DOWNFALL,
    );
    let mut runner = scenario.build();
    let life = runner.life(P1);

    let legal = offered_for_spell(&mut runner, beast_within);
    assert_offered(&legal, &[object(lotus)], &[]);
    let legal = offered_for_spell(&mut runner, bolt);
    assert_offered(&legal, &[player(P1)], &[]);

    runner.cast(bolt).target_player(P1).commit();
    assert_eq!(runner.state().stack.len(), 1, "the Bolt is on the stack");
    if remove_kaya {
        pass_priority_to(&mut runner, P1);
        runner.cast(downfall).target_object(kaya).resolve();
    }
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&kaya].zone,
        if remove_kaya {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        }
    );
    runner.life(P1) - life
}

/// CR 608.2b + ruling: if Kaya leaves while the spell is on the stack, the hexproof
/// opponent is an illegal target again.
#[test]
fn kaya_opens_players_and_permanents_only_while_she_stays() {
    assert_eq!(bolt_through_kaya(false), -3, "P1 is a legal target");
    assert_eq!(bolt_through_kaya(true), 0, "the Bolt does not resolve");
}

/// CR 702.11c: a bypass whose subject is only creatures leaves the opponent's own
/// hexproof in force (Glaring Spotlight, Nowhere to Run).
#[test]
fn creature_only_bypass_does_not_open_players() {
    for (name, oracle) in [
        ("Glaring Spotlight", GLARING_SPOTLIGHT),
        ("Nowhere to Run", NOWHERE_TO_RUN),
    ] {
        let mut scenario = table(2);
        if name == "Glaring Spotlight" {
            scenario.add_artifact_from_oracle(P0, name, oracle);
        } else {
            scenario.add_enchantment_from_oracle(P0, name, oracle);
        }
        orb(&mut scenario, P1);
        let bogle = bogle(&mut scenario, P1);
        let bolt = bolt(&mut scenario, P0);
        let mut runner = scenario.build();
        let legal = offered_for_spell(&mut runner, bolt);
        assert_offered(&legal, &[player(P0), object(bogle)], &[player(P1)]);
    }
}
