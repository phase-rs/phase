//! Issue #10958: a repeatable mana ability with no {T} in its cost counts once
//! for every activation its shared supply pays for, for castability.
//!
//! Oracle text (MTGJSON):
//! - Treasonous Ogre: "Pay 3 life: Add {R}."
//! - Ashnod's Altar: "Sacrifice a creature: Add {C}{C}."
//! - Phyrexian Altar: "Sacrifice a creature: Add one mana of any color."
//! - Krark-Clan Ironworks: "Sacrifice an artifact: Add {C}{C}."
//! - Lotus Petal: "{T}, Sacrifice this artifact: Add one mana of any color."
//! - Blood Celebrant: "{B}, Pay 1 life: Add one mana of any color."
//! - Elfhame Druid: "{T}: Add {G}." (and a kicked-only {G}{G} ability)
//!
//! CR 605.3a: a player may activate a mana ability while paying a spell's
//! cost, and nothing but its cost limits how often an ability without {T} is
//! activated. CR 119.4 + CR 118.3: each life payment needs that much life, so
//! two Ogres share one life total; CR 701.21a: each sacrificed creature is
//! gone, so two altars share one pool of creatures.

use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    battlefield: Vec<ObjectId>,
}

/// P0 in their precombat main phase at `life`, with `spell` in hand and
/// `permanents` (printed cards) on the battlefield.
fn board(life: i32, spell: &str, permanents: &[&str]) -> Board {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    let battlefield = permanents
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    runner.state_mut().players[0].life = life;
    for id in &battlefield {
        runner
            .state_mut()
            .objects
            .get_mut(id)
            .unwrap()
            .summoning_sick = false;
    }
    Board {
        runner,
        spell,
        battlefield,
    }
}

fn offered(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// Cast `spell` in Auto mode; Auto can't activate a pay-life or sacrifice mana
/// ability itself, so the cast must stop at the mana-payment step for the
/// caster (CR 601.2g) rather than be refused.
fn cast_to_mana_payment(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the offered cast is accepted");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "the cast waits for the caster's mana abilities, got {:?}",
        runner.state().waiting_for
    );
}

fn activate(runner: &mut GameRunner, source: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: mana_ability_index(runner, source),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the mana ability activates during payment");
}

fn mana_ability_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(engine::game::mana_abilities::is_mana_ability)
        .expect("the source has a mana ability")
}

/// Answer a sacrifice-cost prompt with `fodder`.
fn sacrifice(runner: &mut GameRunner, fodder: ObjectId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
        "the altar asks which creature to sacrifice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("the creature is a legal sacrifice");
}

fn finish_payment(runner: &mut GameRunner, spell: ObjectId) {
    runner
        .act(GameAction::PassPriority)
        .expect("the pool pays the rest of the cost");
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == spell),
        "the paid spell is on the stack, waiting for {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "the cost used every mana the activations added"
    );
}

/// Divination {2}{U} with an Island and one Treasonous Ogre at 20 life: the
/// Ogre pays {2} with two activations (6 life).
#[test]
fn one_treasonous_ogre_pays_two_generic_with_two_activations() {
    let Board {
        mut runner,
        spell,
        battlefield,
    } = board(20, "Divination", &["Island", "Treasonous Ogre"]);
    let (island, ogre) = (battlefield[0], battlefield[1]);
    assert!(offered(&runner, spell), "Divination is castable");

    cast_to_mana_payment(&mut runner, spell);
    activate(&mut runner, island);
    activate(&mut runner, ogre);
    activate(&mut runner, ogre);
    finish_payment(&mut runner, spell);
    assert_eq!(runner.state().players[0].life, 14);
}

/// Ball Lightning {R}{R}{R} with one Treasonous Ogre at 20 life: three
/// activations of the one Ogre cover all three red shards.
#[test]
fn one_treasonous_ogre_covers_three_red_shards() {
    let Board {
        mut runner,
        spell,
        battlefield,
    } = board(20, "Ball Lightning", &["Treasonous Ogre"]);
    let ogre = battlefield[0];
    assert!(offered(&runner, spell), "Ball Lightning is castable");

    cast_to_mana_payment(&mut runner, spell);
    for _ in 0..3 {
        activate(&mut runner, ogre);
    }
    finish_payment(&mut runner, spell);
    assert_eq!(runner.state().players[0].life, 11);
}

/// CR 119.4: three red shards need 9 life; at 8 life one Ogre pays only two.
#[test]
fn treasonous_ogre_activations_stop_at_the_life_total() {
    let Board { runner, spell, .. } = board(8, "Ball Lightning", &["Treasonous Ogre"]);
    assert!(
        !offered(&runner, spell),
        "8 life pays for two {{R}}, not the three Ball Lightning needs"
    );
}

/// CR 119.4 + CR 118.3: two Ogres share one life total. At 5 life only one
/// 3-life payment can be made, so the Island and the Ogres make {U}{R}, short
/// of Divination's {2}{U}; at 6 life both payments can be made.
#[test]
fn two_treasonous_ogres_share_one_life_total() {
    let permanents = ["Island", "Treasonous Ogre", "Treasonous Ogre"];
    let Board { runner, spell, .. } = board(5, "Divination", &permanents);
    assert!(
        !offered(&runner, spell),
        "5 life pays for one Ogre activation, not one per Ogre"
    );

    let Board { runner, spell, .. } = board(6, "Divination", &permanents);
    assert!(
        offered(&runner, spell),
        "6 life pays for two Ogre activations (CR 119.4: life may be paid down to 0)"
    );
}

/// Juggernaut {4} with Ashnod's Altar and two Walking Corpses: two altar
/// activations, each sacrificing one Corpse, add {C}{C}{C}{C}.
#[test]
fn ashnods_altar_pays_four_with_two_creatures() {
    let Board {
        mut runner,
        spell,
        battlefield,
    } = board(
        20,
        "Juggernaut",
        &["Ashnod's Altar", "Walking Corpse", "Walking Corpse"],
    );
    let (altar, corpse_a, corpse_b) = (battlefield[0], battlefield[1], battlefield[2]);
    assert!(offered(&runner, spell), "Juggernaut is castable");

    cast_to_mana_payment(&mut runner, spell);
    activate(&mut runner, altar);
    sacrifice(&mut runner, corpse_a);
    activate(&mut runner, altar);
    sacrifice(&mut runner, corpse_b);
    finish_payment(&mut runner, spell);
    for corpse in [corpse_a, corpse_b] {
        assert!(runner.state().players[0].graveyard.contains(&corpse));
    }
}

/// CR 701.21a: two altars share one pool of creatures. With one Walking
/// Corpse, Ashnod's Altar and Phyrexian Altar together make at most {C}{C}, so
/// Coalition Relic {3} is not castable; with a second Corpse, Ashnod's Altar
/// makes {4} for Juggernaut.
#[test]
fn two_altars_share_one_pool_of_creatures() {
    let Board { runner, spell, .. } = board(
        20,
        "Coalition Relic",
        &["Ashnod's Altar", "Phyrexian Altar", "Walking Corpse"],
    );
    assert!(
        !offered(&runner, spell),
        "one creature is sacrificed once, to one altar"
    );

    let Board { runner, spell, .. } = board(
        20,
        "Juggernaut",
        &[
            "Ashnod's Altar",
            "Phyrexian Altar",
            "Walking Corpse",
            "Walking Corpse",
        ],
    );
    assert!(
        offered(&runner, spell),
        "two creatures sacrificed to Ashnod's Altar make {{4}}"
    );
}

/// CR 701.21a: with one Walking Corpse, the creature goes to Phyrexian Altar
/// for {B} (Dark Ritual) or to Ashnod's Altar for {C}{C}, never both, so a
/// second Walking Corpse ({1}{B}) is not castable.
#[test]
fn one_creature_pays_black_or_two_colorless_not_both() {
    let altars = ["Ashnod's Altar", "Phyrexian Altar", "Walking Corpse"];
    let Board { runner, spell, .. } = board(20, "Dark Ritual", &altars);
    assert!(
        offered(&runner, spell),
        "Phyrexian Altar makes {{B}} from the creature Ashnod's Altar would take"
    );

    let Board { runner, spell, .. } = board(20, "Walking Corpse", &altars);
    assert!(
        !offered(&runner, spell),
        "one creature makes {{B}} or {{C}}{{C}}, short of {{1}}{{B}}"
    );
}

/// CR 701.21a: Krark-Clan Ironworks sacrifices itself for {C}{C} and Lotus
/// Petal sacrifices itself for {G}, so Grizzly Bears ({1}{G}) is castable even
/// though Lotus Petal is also artifact fodder for the Ironworks.
#[test]
fn self_sacrificing_fodder_still_pays_its_color() {
    let Board { runner, spell, .. } = board(
        20,
        "Grizzly Bears",
        &["Krark-Clan Ironworks", "Lotus Petal"],
    );
    assert!(
        offered(&runner, spell),
        "Lotus Petal makes {{G}} and the Ironworks sacrifices itself for {{C}}{{C}}"
    );
}

/// Blood Celebrant converts the Swamp's {B} into {G} for Giant Growth: an
/// ability that only converts mana (net 0) is still planned once.
#[test]
fn a_mana_converting_repeatable_ability_still_covers_a_shard() {
    let Board { runner, spell, .. } = board(20, "Giant Growth", &["Swamp", "Blood Celebrant"]);
    assert!(
        offered(&runner, spell),
        "Blood Celebrant turns {{B}} into {{G}}"
    );
}

/// CR 119.4 + CR 118.3: the colored shards share the life total too. At 5 life
/// two Ogres make one {R}, short of Ember Hauler's {R}{R}; at 6 life, two.
#[test]
fn two_treasonous_ogres_share_one_life_total_for_colored_shards() {
    let ogres = ["Treasonous Ogre", "Treasonous Ogre"];
    let Board { runner, spell, .. } = board(5, "Ember Hauler", &ogres);
    assert!(
        !offered(&runner, spell),
        "5 life pays for one {{R}}, not one per Ogre"
    );

    let Board { runner, spell, .. } = board(6, "Ember Hauler", &ogres);
    assert!(offered(&runner, spell), "6 life pays for {{R}}{{R}}");
}

/// CR 701.21a: a creature tapped for mana can still be sacrificed. Elfhame
/// Druid ("{T}: Add {G}.") taps for {G}, then Ashnod's Altar sacrifices it
/// and a Grizzly Bears for {C}{C}{C}{C}: Spined Wurm ({4}{G}) is paid.
#[test]
fn a_creature_tapped_for_mana_is_still_altar_fodder() {
    let Board {
        mut runner,
        spell,
        battlefield,
    } = board(
        20,
        "Spined Wurm",
        &["Elfhame Druid", "Ashnod's Altar", "Grizzly Bears"],
    );
    let (druid, altar, bears) = (battlefield[0], battlefield[1], battlefield[2]);
    assert!(offered(&runner, spell), "Spined Wurm is castable");

    cast_to_mana_payment(&mut runner, spell);
    activate(&mut runner, druid);
    activate(&mut runner, altar);
    sacrifice(&mut runner, druid);
    activate(&mut runner, altar);
    sacrifice(&mut runner, bears);
    finish_payment(&mut runner, spell);
}
