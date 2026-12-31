//! CR 608.2c + CR 608.2h: a trailing "if" that compares the target's power or toughness with a
//! game value is checked as the spell or ability resolves (phase-rs/phase#9091, Titan's
//! Presence; Getaway Glamer), and a revealed card with `*` power counts its defined power
//! (CR 208.2a + CR 604.3).

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    AbilityCondition, Comparator, ObjectScope, QuantityExpr, QuantityRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::{PlayerId, TargetRef};

const P2: PlayerId = PlayerId(2);

const TITANS_PRESENCE: &str = "As an additional cost to cast this spell, reveal a colorless creature card from your hand.\nExile target creature if its power is less than or equal to the revealed card's power.";
const GETAWAY_GLAMER: &str = "Spree (Choose one or more additional costs.)\n+ {1} — Exile target nontoken creature. Return it to the battlefield under its owner's control at the beginning of the next end step.\n+ {2} — Destroy target creature if no other creature has greater power.";
const DESPERATE_PLEA: &str = "As an additional cost to cast this spell, sacrifice a creature.\nChoose one or both —\n• Return target creature card from your graveyard to the battlefield if its power is less than or equal to the sacrificed creature's power.\n• Destroy target creature.";
const EXERT_INFLUENCE: &str = "Converge — Gain control of target creature if its power is less than or equal to the number of colors of mana spent to cast this spell.";
const GHASTLY_DEMISE: &str = "Destroy target nonblack creature if its toughness is less than or equal to the number of cards in your graveyard.";
const UNIFIED_STRIKE: &str = "Exile target attacking creature if its power is less than or equal to the number of Soldiers on the battlefield.";
const SAGE_EYE_AVENGERS: &str = "Prowess (Whenever you cast a noncreature spell, this creature gets +1/+1 until end of turn.)\nWhenever this creature attacks, you may return target creature to its owner's hand if its power is less than this creature's power.";
const PSYCHOSIS_CRAWLER: &str = "Psychosis Crawler's power and toughness are each equal to the number of cards in your hand.\nWhenever you draw a card, each opponent loses 1 life.";
const CHARGE: &str = "As an additional cost to cast this spell, reveal a creature card from your hand.\nCharge of the Forever-Beast deals damage to target creature or planeswalker equal to the revealed card's power.";
const MONSTROUS_EMERGENCE: &str = "As an additional cost to cast this spell, choose a creature you control or reveal a creature card from your hand.\nMonstrous Emergence deals damage equal to the power of the creature you chose or the card you revealed to target creature.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const FUNERAL_CHARM: &str = "Choose one —\n• Target player discards a card.\n• Target creature gets +2/-1 until end of turn.\n• Target creature gains swampwalk until end of turn. (It can't be blocked as long as defending player controls a Swamp.)";
const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const SLIP_OUT_THE_BACK: &str = "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)";
const SWORDS_TO_PLOWSHARES: &str =
    "Exile target creature. Its controller gains life equal to its power.";
const FIRESTORM_PHOENIX: &str = "Flying\nIf this creature would die, return it to its owner's hand instead. Until that player's next turn, that player plays with that card revealed in their hand and can't play it.";
const FLING: &str = "As an additional cost to cast this spell, sacrifice a creature.\nFling deals damage equal to the sacrificed creature's power to any target.";

fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn pool(scenario: &mut GameScenario, player: PlayerId, mana: &[ManaType]) {
    scenario.with_mana_pool(
        player,
        mana.iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    text: &str,
    mana_cost: ManaCost,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, is_instant, text)
        .with_mana_cost(mana_cost)
        .id()
}

fn creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    power: i32,
    toughness: i32,
) -> ObjectId {
    scenario.add_creature(player, name, power, toughness).id()
}

fn card_in_hand(scenario: &mut GameScenario, name: &str, power: i32, toughness: i32) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, name, power, toughness)
        .id()
}

fn crawler_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Psychosis Crawler", 0, 0)
        .as_artifact_creature()
        .from_oracle_text(PSYCHOSIS_CRAWLER)
        .id()
}

fn zone(state: &GameState, id: ObjectId) -> Zone {
    state.objects[&id].zone
}

/// Reach guard for every row: the spell really resolved.
fn assert_resolved(state: &GameState, spell: ObjectId) {
    assert!(state.stack.is_empty(), "stack: {:?}", state.stack);
    assert_eq!(zone(state, spell), Zone::Graveyard, "spell resolved");
}

fn pass(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).expect("pass priority");
}

/// P0 discards `card` to P1's Funeral Charm while P0's spell waits on the stack.
fn respond_with_discard(runner: &mut GameRunner, charm: ObjectId, card: ObjectId) {
    pass(runner);
    runner
        .cast(charm)
        .modes(&[0])
        .target_player(P0)
        .discard(&[card])
        .resolve();
    assert_eq!(zone(runner.state(), card), Zone::Graveyard, "discarded");
}

fn funeral_charm(scenario: &mut GameScenario) -> ObjectId {
    pool(scenario, P1, &[ManaType::Black]);
    spell(
        scenario,
        P1,
        "Funeral Charm",
        true,
        FUNERAL_CHARM,
        cost(&[ManaCostShard::Black], 0),
    )
}

fn titans_presence(scenario: &mut GameScenario) -> ObjectId {
    pool(
        scenario,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    spell(
        scenario,
        P0,
        "Titan's Presence",
        true,
        TITANS_PRESENCE,
        cost(&[], 3),
    )
}

/// Titan's Presence revealing a `reveal` card at a lone `target`; returns the target's zone.
fn presence_against(reveal: (&str, i32, i32), target: (&str, i32, i32)) -> Zone {
    let mut scenario = board();
    let presence = titans_presence(&mut scenario);
    let revealed = card_in_hand(&mut scenario, reveal.0, reveal.1, reveal.2);
    let victim = creature(&mut scenario, P1, target.0, target.1, target.2);
    let mut runner = scenario.build();
    runner
        .cast(presence)
        .target_object(victim)
        .pay_cost_with(&[revealed])
        .resolve();
    assert_resolved(runner.state(), presence);
    assert_eq!(zone(runner.state(), revealed), Zone::Hand);
    zone(runner.state(), victim)
}

#[test]
fn titans_presence_compares_the_target_with_the_revealed_card() {
    let devastator = ("Eldrazi Devastator", 8, 9);
    assert_eq!(
        presence_against(devastator, ("Gigantosaurus", 10, 10)),
        Zone::Battlefield
    );
    assert_eq!(
        presence_against(devastator, ("Craw Wurm", 6, 4)),
        Zone::Exile
    );
    let walker = ("Phyrexian Walker", 0, 3);
    assert_eq!(presence_against(walker, ("Ornithopter", 0, 2)), Zone::Exile);
    assert_eq!(
        presence_against(walker, ("Savannah Lions", 2, 1)),
        Zone::Battlefield
    );
    let parasite = ("Spinal Parasite", -1, -1);
    assert_eq!(
        presence_against(parasite, ("Ornithopter", 0, 2)),
        Zone::Battlefield
    );
    assert_eq!(
        presence_against(parasite, ("Char-Rumbler", -1, 3)),
        Zone::Exile
    );
}

#[test]
fn titans_presence_checks_power_on_resolution() {
    let mut scenario = board();
    let presence = titans_presence(&mut scenario);
    let devastator = card_in_hand(&mut scenario, "Eldrazi Devastator", 8, 9);
    let wurm = creature(&mut scenario, P1, "Craw Wurm", 6, 4);
    pool(&mut scenario, P1, &[ManaType::Green]);
    let growth = spell(
        &mut scenario,
        P1,
        "Giant Growth",
        true,
        GIANT_GROWTH,
        cost(&[ManaCostShard::Green], 0),
    );
    let mut runner = scenario.build();
    runner
        .cast(presence)
        .target_object(wurm)
        .pay_cost_with(&[devastator])
        .commit();
    pass(&mut runner);
    runner.cast(growth).target_object(wurm).resolve();
    assert_resolved(runner.state(), presence);
    assert_eq!(zone(runner.state(), wurm), Zone::Battlefield);
}

#[test]
fn titans_presence_uses_a_discarded_revealed_cards_power() {
    for (name, power, expected) in [
        ("Craw Wurm", 6, Zone::Exile),
        ("Gigantosaurus", 10, Zone::Battlefield),
    ] {
        let mut scenario = board();
        let presence = titans_presence(&mut scenario);
        let devastator = card_in_hand(&mut scenario, "Eldrazi Devastator", 8, 9);
        let victim = creature(&mut scenario, P2, name, power, power);
        let charm = funeral_charm(&mut scenario);
        let mut runner = scenario.build();
        runner
            .cast(presence)
            .target_object(victim)
            .pay_cost_with(&[devastator])
            .commit();
        respond_with_discard(&mut runner, charm, devastator);
        assert_resolved(runner.state(), presence);
        assert_eq!(zone(runner.state(), victim), expected, "{name}");
    }
}

#[test]
fn a_copy_of_titans_presence_knows_the_revealed_card() {
    for retarget in [true, false] {
        let mut scenario = board();
        let presence = titans_presence(&mut scenario);
        let devastator = card_in_hand(&mut scenario, "Eldrazi Devastator", 8, 9);
        let gigantosaurus = creature(&mut scenario, P1, "Gigantosaurus", 10, 10);
        let elemental = creature(&mut scenario, P2, "Air Elemental", 4, 4);
        pool(&mut scenario, P1, &[ManaType::Blue, ManaType::Blue]);
        let twincast = spell(
            &mut scenario,
            P1,
            "Twincast",
            true,
            TWINCAST,
            cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 0),
        );
        let mut runner = scenario.build();
        runner
            .cast(presence)
            .target_object(gigantosaurus)
            .pay_cost_with(&[devastator])
            .commit();
        pass(&mut runner);
        runner.cast(twincast).target_object(presence).resolve();
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: retarget.then_some(TargetRef::Object(elemental)),
            })
            .expect("answer the copy's target");
        runner.advance_until_stack_empty();
        assert_resolved(runner.state(), presence);
        assert_eq!(zone(runner.state(), gigantosaurus), Zone::Battlefield);
        let expected = if retarget {
            Zone::Exile
        } else {
            Zone::Battlefield
        };
        assert_eq!(zone(runner.state(), elemental), expected);
    }
}

#[test]
fn a_revealed_star_power_card_counts_its_defined_power() {
    for (name, power, expected) in [
        ("Hill Giant", 3, Zone::Exile),
        ("Air Elemental", 4, Zone::Battlefield),
    ] {
        let mut scenario = board();
        let presence = titans_presence(&mut scenario);
        let crawler = crawler_in_hand(&mut scenario);
        scenario.with_cards_in_hand(P0, &["Filler One", "Filler Two"]);
        let victim = creature(&mut scenario, P1, name, power, power);
        let mut runner = scenario.build();
        runner
            .cast(presence)
            .target_object(victim)
            .pay_cost_with(&[crawler])
            .resolve();
        assert_resolved(runner.state(), presence);
        assert_eq!(zone(runner.state(), victim), expected, "{name}");
    }
}

#[test]
fn a_discarded_star_power_card_keeps_its_power_at_payment() {
    for (name, power, expected) in [
        ("Hill Giant", 3, Zone::Exile),
        ("Air Elemental", 4, Zone::Battlefield),
    ] {
        let mut scenario = board();
        let presence = titans_presence(&mut scenario);
        let crawler = crawler_in_hand(&mut scenario);
        scenario.with_cards_in_hand(P0, &["Filler One", "Filler Two"]);
        let victim = creature(&mut scenario, P2, name, power, power);
        let charm = funeral_charm(&mut scenario);
        let mut runner = scenario.build();
        runner
            .cast(presence)
            .target_object(victim)
            .pay_cost_with(&[crawler])
            .commit();
        respond_with_discard(&mut runner, charm, crawler);
        assert_resolved(runner.state(), presence);
        assert_eq!(zone(runner.state(), victim), expected, "{name}");
    }
}

#[test]
fn charge_reads_a_revealed_star_card_live_while_in_hand() {
    let mut scenario = board();
    pool(
        &mut scenario,
        P0,
        &[ManaType::Green, ManaType::Colorless, ManaType::Colorless],
    );
    let charge = spell(
        &mut scenario,
        P0,
        "Charge of the Forever-Beast",
        false,
        CHARGE,
        cost(&[ManaCostShard::Green], 2),
    );
    let crawler = crawler_in_hand(&mut scenario);
    let filler = scenario.add_card_to_hand(P0, "Filler One");
    scenario.add_card_to_hand(P0, "Filler Two");
    let elemental = creature(&mut scenario, P1, "Air Elemental", 4, 4);
    let charm = funeral_charm(&mut scenario);
    let mut runner = scenario.build();
    runner
        .cast(charge)
        .target_object(elemental)
        .pay_cost_with(&[crawler])
        .commit();
    respond_with_discard(&mut runner, charm, filler);
    assert_resolved(runner.state(), charge);
    assert_eq!(
        runner.state().objects[&elemental].damage_marked(Reader::Outside),
        2
    );
}

#[test]
fn monstrous_emergence_keeps_a_discarded_star_cards_power() {
    let mut scenario = board();
    pool(&mut scenario, P0, &[ManaType::Green, ManaType::Colorless]);
    let emergence = spell(
        &mut scenario,
        P0,
        "Monstrous Emergence",
        false,
        MONSTROUS_EMERGENCE,
        cost(&[ManaCostShard::Green], 1),
    );
    let crawler = crawler_in_hand(&mut scenario);
    scenario.with_cards_in_hand(P0, &["Filler One", "Filler Two"]);
    let elemental = creature(&mut scenario, P1, "Air Elemental", 4, 4);
    let charm = funeral_charm(&mut scenario);
    let mut runner = scenario.build();
    runner
        .cast(emergence)
        .target_object(elemental)
        .pay_cost_with(&[crawler])
        .commit();
    respond_with_discard(&mut runner, charm, crawler);
    assert_resolved(runner.state(), emergence);
    assert_eq!(
        runner.state().objects[&elemental].damage_marked(Reader::Outside),
        3
    );
}

/// A sacrificed creature that returns to hand is not a revealed card: its power is the one it
/// last had on the battlefield.
#[test]
fn fling_uses_a_returned_phoenixs_battlefield_power() {
    let mut scenario = board();
    pool(
        &mut scenario,
        P0,
        &[ManaType::Green, ManaType::Red, ManaType::Colorless],
    );
    let phoenix = scenario
        .add_creature(P0, "Firestorm Phoenix", 3, 2)
        .from_oracle_text_with_keywords(&["Flying"], FIRESTORM_PHOENIX)
        .id();
    let growth = spell(
        &mut scenario,
        P0,
        "Giant Growth",
        true,
        GIANT_GROWTH,
        cost(&[ManaCostShard::Green], 0),
    );
    let fling = spell(
        &mut scenario,
        P0,
        "Fling",
        true,
        FLING,
        cost(&[ManaCostShard::Red], 1),
    );
    let mut runner = scenario.build();
    runner.cast(growth).target_object(phoenix).resolve();
    assert_eq!(
        runner.state().objects[&phoenix].power(Reader::Outside),
        Some(6)
    );
    let outcome = runner
        .cast(fling)
        .target_player(P1)
        .pay_cost_with(&[phoenix])
        .resolve();
    assert_eq!(outcome.zone_of(phoenix), Zone::Hand);
    assert_eq!(outcome.life_delta(P1), -6);
}

fn glamer(scenario: &mut GameScenario) -> ObjectId {
    pool(
        scenario,
        P0,
        &[
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    scenario
        .add_spell_to_hand(P0, "Getaway Glamer", true)
        .from_oracle_text_with_keywords(&["Spree"], GETAWAY_GLAMER)
        .with_mana_cost(cost(&[ManaCostShard::White], 0))
        .id()
}

#[test]
fn glamer_destroy_mode_counts_every_players_creatures() {
    for (aim_at_wurm, expected) in [(false, Zone::Battlefield), (true, Zone::Graveyard)] {
        let mut scenario = board();
        let spell_id = glamer(&mut scenario);
        creature(&mut scenario, P0, "Grizzly Bears", 2, 2);
        let elemental = creature(&mut scenario, P1, "Air Elemental", 4, 4);
        let wurm = creature(&mut scenario, P2, "Craw Wurm", 6, 4);
        let victim = if aim_at_wurm { wurm } else { elemental };
        let mut runner = scenario.build();
        runner
            .cast(spell_id)
            .modes(&[1])
            .target_object(victim)
            .resolve();
        assert_resolved(runner.state(), spell_id);
        assert_eq!(zone(runner.state(), victim), expected);
    }
}

/// Ties pass, including ties at a negative power.
#[test]
fn glamer_destroy_mode_allows_ties() {
    for (name, power, toughness) in [("Hill Giant", 3, 3), ("Char-Rumbler", -1, 3)] {
        let mut scenario = board();
        let spell_id = glamer(&mut scenario);
        let first = creature(&mut scenario, P1, name, power, toughness);
        creature(&mut scenario, P2, name, power, toughness);
        let mut runner = scenario.build();
        runner
            .cast(spell_id)
            .modes(&[1])
            .target_object(first)
            .resolve();
        assert_resolved(runner.state(), spell_id);
        assert_eq!(zone(runner.state(), first), Zone::Graveyard, "{name}");
    }
}

/// CR 702.26b: a phased-out creature is not counted.
#[test]
fn glamer_destroy_mode_ignores_a_phased_out_creature() {
    let mut scenario = board();
    let spell_id = glamer(&mut scenario);
    let elemental = creature(&mut scenario, P1, "Air Elemental", 4, 4);
    let wurm = creature(&mut scenario, P2, "Craw Wurm", 6, 4);
    pool(&mut scenario, P2, &[ManaType::Blue]);
    let slip = spell(
        &mut scenario,
        P2,
        "Slip Out the Back",
        true,
        SLIP_OUT_THE_BACK,
        cost(&[ManaCostShard::Blue], 0),
    );
    let mut runner = scenario.build();
    runner
        .cast(spell_id)
        .modes(&[1])
        .target_object(elemental)
        .commit();
    pass(&mut runner);
    pass(&mut runner);
    runner.cast(slip).target_object(wurm).resolve();
    assert_resolved(runner.state(), spell_id);
    assert_eq!(zone(runner.state(), elemental), Zone::Graveyard);
}

/// CR 700.2 + CR 608.2c: the second mode reads its own target, after the first mode applied.
#[test]
fn glamer_later_mode_reads_its_own_target() {
    // (exiled, destroy target, other creature, destroy target's expected zone)
    type Row = (
        (&'static str, i32),
        (&'static str, i32),
        Option<(&'static str, i32)>,
        Zone,
    );
    let rows: [Row; 3] = [
        (
            ("Savannah Lions", 2),
            ("Craw Wurm", 6),
            None,
            Zone::Graveyard,
        ),
        (
            ("Craw Wurm", 6),
            ("Grizzly Bears", 2),
            Some(("Air Elemental", 4)),
            Zone::Battlefield,
        ),
        (
            ("Craw Wurm", 6),
            ("Air Elemental", 4),
            None,
            Zone::Graveyard,
        ),
    ];
    for (exiled, destroyed, other, expected) in rows {
        let mut scenario = board();
        let spell_id = glamer(&mut scenario);
        let first = creature(&mut scenario, P1, exiled.0, exiled.1, 4);
        let second = creature(&mut scenario, P2, destroyed.0, destroyed.1, 4);
        if let Some((name, power)) = other {
            creature(&mut scenario, P1, name, power, 4);
        }
        let mut runner = scenario.build();
        runner
            .cast(spell_id)
            .modes(&[0, 1])
            .target_objects(&[first, second])
            .resolve();
        assert_resolved(runner.state(), spell_id);
        assert_eq!(zone(runner.state(), first), Zone::Exile);
        assert_eq!(zone(runner.state(), second), expected, "{destroyed:?}");
        runner.advance_to_end_step();
        runner.advance_until_stack_empty();
        assert_eq!(zone(runner.state(), first), Zone::Battlefield, "returns");
    }
}

/// CR 608.2b: an illegal target in the second mode gets no effect and asks for no new one.
#[test]
fn glamer_later_mode_with_an_illegal_target_does_nothing() {
    let mut scenario = board();
    let spell_id = glamer(&mut scenario);
    let bears = creature(&mut scenario, P1, "Grizzly Bears", 2, 2);
    let rumbler = creature(&mut scenario, P1, "Char-Rumbler", -1, 3);
    let thopter = creature(&mut scenario, P1, "Ornithopter", 0, 2);
    let elemental = creature(&mut scenario, P2, "Air Elemental", 4, 4);
    pool(&mut scenario, P1, &[ManaType::White]);
    let swords = spell(
        &mut scenario,
        P1,
        "Swords to Plowshares",
        true,
        SWORDS_TO_PLOWSHARES,
        cost(&[ManaCostShard::White], 0),
    );
    let mut runner = scenario.build();
    runner
        .cast(spell_id)
        .modes(&[0, 1])
        .target_objects(&[bears, elemental])
        .commit();
    pass(&mut runner);
    runner.cast(swords).target_object(elemental).resolve();
    assert_resolved(runner.state(), spell_id);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(zone(runner.state(), bears), Zone::Exile);
    assert_eq!(zone(runner.state(), rumbler), Zone::Battlefield);
    assert_eq!(zone(runner.state(), thopter), Zone::Battlefield);
}

#[test]
fn desperate_plea_compares_the_graveyard_target_with_the_sacrificed_creature() {
    for (name, power, expected) in [
        ("Craw Wurm", 6, Zone::Graveyard),
        ("Hill Giant", 3, Zone::Battlefield),
    ] {
        let mut scenario = board();
        pool(&mut scenario, P0, &[ManaType::Black, ManaType::Colorless]);
        let plea = spell(
            &mut scenario,
            P0,
            "Desperate Plea",
            false,
            DESPERATE_PLEA,
            cost(&[ManaCostShard::Black], 1),
        );
        let fodder = creature(&mut scenario, P0, "Air Elemental", 4, 4);
        let card = scenario
            .add_creature_to_graveyard(P0, name, power, power)
            .id();
        let bears = creature(&mut scenario, P1, "Grizzly Bears", 2, 2);
        let mut runner = scenario.build();
        runner
            .cast(plea)
            .modes(&[0, 1])
            .target_objects(&[card, bears])
            .pay_cost_with(&[fodder])
            .resolve();
        assert_resolved(runner.state(), plea);
        assert_eq!(zone(runner.state(), card), expected, "{name}");
        assert_eq!(zone(runner.state(), bears), Zone::Graveyard);
    }
}

#[test]
fn exert_influence_compares_with_the_colors_spent() {
    for (name, power, expected) in [("Craw Wurm", 6, P1), ("Hill Giant", 3, P0)] {
        let mut scenario = board();
        pool(
            &mut scenario,
            P0,
            &[
                ManaType::Blue,
                ManaType::Red,
                ManaType::Green,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Green);
        let exert = spell(
            &mut scenario,
            P0,
            "Exert Influence",
            false,
            EXERT_INFLUENCE,
            cost(&[ManaCostShard::Blue], 4),
        );
        let victim = creature(&mut scenario, P1, name, power, 4);
        let growth = spell(
            &mut scenario,
            P0,
            "Giant Growth",
            true,
            GIANT_GROWTH,
            cost(&[ManaCostShard::Green], 0),
        );
        let mut runner = scenario.build();
        runner.cast(exert).target_object(victim).resolve();
        assert_resolved(runner.state(), exert);
        assert_eq!(
            runner.state().objects[&victim].controller,
            expected,
            "{name}"
        );
        if expected == P0 {
            runner.cast(growth).target_object(victim).resolve();
            assert_eq!(runner.state().objects[&victim].controller, P0);
        }
    }
}

/// The spell is not yet in the graveyard while it counts the cards there.
#[test]
fn ghastly_demise_compares_toughness_with_the_graveyard() {
    for (name, toughness, expected) in [
        ("Air Elemental", 4, Zone::Battlefield),
        ("Hill Giant", 3, Zone::Graveyard),
    ] {
        let mut scenario = board();
        pool(&mut scenario, P0, &[ManaType::Black]);
        let demise = spell(
            &mut scenario,
            P0,
            "Ghastly Demise",
            true,
            GHASTLY_DEMISE,
            cost(&[ManaCostShard::Black], 0),
        );
        scenario.with_graveyard(P0, &["One", "Two", "Three"]);
        let victim = creature(&mut scenario, P1, name, toughness, toughness);
        let mut runner = scenario.build();
        runner.cast(demise).target_object(victim).resolve();
        assert_resolved(runner.state(), demise);
        assert_eq!(zone(runner.state(), victim), expected, "{name}");
    }
}

#[test]
fn unified_strike_counts_every_soldier() {
    for (extra_soldier, expected) in [(false, Zone::Battlefield), (true, Zone::Exile)] {
        let mut scenario = board();
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::White);
        let strike = spell(
            &mut scenario,
            P0,
            "Unified Strike",
            true,
            UNIFIED_STRIKE,
            cost(&[ManaCostShard::White], 0),
        );
        let giant = creature(&mut scenario, P0, "Hill Giant", 3, 3);
        let mut soldiers = vec![P1, P2];
        if extra_soldier {
            soldiers.push(P1);
        }
        for player in soldiers {
            scenario
                .add_creature(player, "Elite Vanguard", 2, 1)
                .with_subtypes(vec!["Soldier"]);
        }
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(giant, AttackTarget::Player(P1))])
            .expect("attack");
        runner.cast(strike).target_object(giant).resolve();
        assert_resolved(runner.state(), strike);
        assert_eq!(zone(runner.state(), giant), expected);
    }
}

#[test]
fn sage_eye_avengers_returns_only_a_weaker_creature() {
    for (name, power, weaker) in [("Air Elemental", 4, false), ("Hill Giant", 3, true)] {
        let mut scenario = board();
        let avengers = scenario
            .add_creature(P0, "Sage-Eye Avengers", 4, 5)
            .from_oracle_text_with_keywords(&["Prowess"], SAGE_EYE_AVENGERS)
            .id();
        let victim = creature(&mut scenario, P1, name, power, power);
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(avengers, AttackTarget::Player(P1))])
            .expect("attack");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(victim)),
            })
            .expect("choose the trigger's target");
        assert_eq!(runner.state().stack.len(), 1, "the trigger is on the stack");
        runner.advance_until_stack_empty();
        if weaker {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { .. }
                ),
                "{:?}",
                runner.state().waiting_for
            );
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("accept the return");
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty());
        let expected = if weaker {
            Zone::Hand
        } else {
            Zone::Battlefield
        };
        assert_eq!(zone(runner.state(), victim), expected, "{name}");
    }
}

/// Neighbouring wordings keep their present reading, and the card left out keeps its warnings.
#[test]
fn neighbouring_wordings_are_unchanged() {
    let creature_types = ["Creature".to_string()];
    let shelinda = parse_oracle_text(
        "Lifelink\nWhenever another creature you control enters, put a +1/+1 counter on that creature if its power is less than Shelinda's power. Otherwise, put a +1/+1 counter on Shelinda.",
        "Shelinda, Yevon Acolyte",
        &["Lifelink".to_string()],
        &creature_types,
        &[],
    );
    let condition = shelinda.triggers[0]
        .execute
        .as_ref()
        .and_then(|ability| ability.condition.clone());
    assert!(
        matches!(
            condition,
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::EventSource,
                        ..
                    }
                },
                comparator: Comparator::LT,
                rhs: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Source,
                        ..
                    }
                },
            })
        ),
        "{condition:?}"
    );

    let banquet = parse_oracle_text(
        "Destroy target creature if it has the least power or is tied for least power among creatures on the battlefield.",
        "Wretched Banquet",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    assert!(
        matches!(
            banquet.abilities[0].condition,
            Some(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Target,
                        ..
                    }
                },
                comparator: Comparator::LE,
                rhs: QuantityExpr::Ref {
                    qty: QuantityRef::PropertyAggregate(_)
                },
            })
        ),
        "{:?}",
        banquet.abilities[0].condition
    );

    let nimbus = parse_oracle_text(
        "Flying\nWhenever this creature attacks, you may return target creature to its owner's hand if that creature's power is less than or equal to the number of Warriors your team controls.",
        "Nimbus Champion",
        &["Flying".to_string()],
        &creature_types,
        &[],
    );
    let warnings = format!("{:?}", nimbus.parse_warnings);
    for detector in ["Condition_If", "DynamicQty"] {
        assert!(warnings.contains(detector), "{detector}: {warnings}");
    }
}
