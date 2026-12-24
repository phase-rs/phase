//! Trinisphere ("As long as this artifact is untapped, each spell that would cost less than three
//! mana to cast costs three mana to cast.") and spells with {X} in a cost.
//!
//! CR 601.2b announces X before CR 601.2f determines the total cost, so whatever X is announced,
//! Chalice of the Void ({X}{X}) and Prismatic Ending ({X}{W}) cost at least three mana under an
//! untapped Trinisphere, and with two mana neither can be cast (CR 601.2h). A spell is on offer
//! exactly when some X can be paid.

use engine::ai_support::legal_actions;
use engine::game::casting::can_cast_object_now;
use engine::game::object_reads::Reader;
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{AlternativeCastKeyword, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

use Trinisphere::{Absent, Tapped, Untapped};

const STREET_SPASM: &str = "Street Spasm deals X damage to target creature without flying you don't control.\nOverload {X}{X}{R}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";
const BROODGUARD_ELITE: &str = "This creature enters with X +1/+1 counters on it.\nWhen this creature leaves the battlefield, put its counters on target creature you control.\nWarp {X}{G} (You may cast this card from your hand for its warp cost. Exile this creature at the beginning of the next end step, then you may cast it from exile on a later turn.)";
const LANTERN_FLARE: &str = "Cleave {X}{R}{W} (You may cast this spell for its cleave cost. If you do, remove the words in square brackets.)\nLantern Flare deals X damage to target creature or planeswalker and you gain X life. [X is the number of creatures you control.]";
const NYXBORN_HYDRA: &str = "Bestow {X}{G}{G} (If you cast this card for its bestow cost, it's an Aura spell with enchant creature. It becomes a creature again if it's not attached.)\nReach, trample\nThis permanent enters with X +1/+1 counters on it.\nEnchanted creature gets +1/+1 for each +1/+1 counter on this Aura and has reach and trample.";
const BATTLE_AT_THE_BRIDGE: &str = "Improvise (Your artifacts can help cast this spell. Each artifact you tap after you're done activating mana abilities pays for {1}.)\nTarget creature gets -X/-X until end of turn. You gain X life.";
const DELVE_TOO_DEEP: &str = "Delve (Each card you exile from your graveyard while casting this spell pays for {1}.)\nTarget creature gets -X/-X until end of turn. If X was 7 or greater, create a 7/7 black and red Demon creature token.";
const THE_CROWD_GOES_WILD: &str = "Assist (Another player can pay up to {X} of this spell's cost. You choose the value of X.)\nSupport X. (Put a +1/+1 counter on each of up to X target creatures.)\nEach creature with a +1/+1 counter on it gains trample until end of turn.";
const ROSHEEN_MEANDERER: &str =
    "{T}: Add {C}{C}{C}{C}. Spend this mana only on costs that contain {X}.";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Trinisphere {
    Untapped,
    Tapped,
    Absent,
}

/// P0's main phase with `lands` untapped basics of `color`, P1's Trinisphere, and whatever
/// `cards` adds.
fn board<T>(
    trinisphere: Trinisphere,
    lands: usize,
    color: ManaColor,
    cards: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, T) {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..lands {
        scenario.add_basic_land(P0, color);
    }
    let permanent = (trinisphere != Absent)
        .then(|| real_card(&mut scenario, P1, "Trinisphere", Zone::Battlefield));
    let placed = cards(&mut scenario);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    if let Some(id) = permanent {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = trinisphere == Tapped;
    }
    (runner, placed)
}

fn real_card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("the integration card fixture is committed");
    scenario.add_real_card(player, name, zone, db)
}

/// A sorcery in P0's hand that the card fixture lacks.
fn sorcery(
    scenario: &mut GameScenario,
    name: &str,
    keyword: &str,
    text: &str,
    cost: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand(P0, name, false)
        .from_oracle_text_with_keywords(&[keyword], text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

/// Whether P0 is offered a cast of `spell`. The offer and the castability check must agree.
fn offered(runner: &GameRunner, spell: ObjectId) -> bool {
    let offered = legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    );
    assert_eq!(can_cast_object_now(runner.state(), P0, spell), offered);
    offered
}

/// Each row is Trinisphere, P0's lands, and whether the spell `cards` returns is offered.
fn assert_offers(
    color: ManaColor,
    cards: impl Fn(&mut GameScenario) -> ObjectId,
    rows: &[(Trinisphere, usize, bool)],
) {
    for &(trinisphere, lands, expected) in rows {
        let (runner, spell) = board(trinisphere, lands, color, &cards);
        assert_eq!(
            offered(&runner, spell),
            expected,
            "Trinisphere {trinisphere:?}, {lands} lands"
        );
    }
}

/// Under an untapped Trinisphere, with one land of `color` for the spell's colored mana, the spell
/// is offered with `needed` other sources (the argument of `cards`) and not with one fewer.
fn assert_offered_with_help(
    color: ManaColor,
    needed: usize,
    cards: impl Fn(&mut GameScenario, usize) -> ObjectId,
) {
    for (help, expected) in [(needed, true), (needed - 1, false)] {
        let (runner, spell) = board(Untapped, 1, color, |scenario| cards(scenario, help));
        assert_eq!(offered(&runner, spell), expected, "{help} other sources");
    }
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is castable");
}

/// Asserts that P0 is asked whether to cast the spell for its `expected` cost.
fn assert_choice(runner: &GameRunner, expected: AlternativeCastKeyword) {
    let waiting_for = &runner.state().waiting_for;
    assert!(
        matches!(waiting_for, WaitingFor::AlternativeCastChoice { keyword, .. } if *keyword == expected),
        "expected the {expected:?} choice, got {waiting_for:?}"
    );
}

/// Answers the X announcement, which must offer exactly 0 to `highest`.
fn announce_x(runner: &mut GameRunner, value: u32, highest: u32) {
    let WaitingFor::ChooseXValue { min, max, .. } = runner.state().waiting_for else {
        panic!(
            "expected the X choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((min, max), (0, highest));
    runner.act(GameAction::ChooseX { value }).expect("legal X");
}

fn untapped_lands(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| {
            o.controller == P0
                && o.zone == Zone::Battlefield
                && !o.tapped
                && o.card_types.core_types.contains(&CoreType::Land)
        })
        .count()
}

/// Chalice of the Void costs {0} for X = 0.
#[test]
fn chalice_of_the_void_is_offered_when_three_mana_are_available() {
    assert_offers(
        ManaColor::White,
        |scenario| real_card(scenario, P0, "Chalice of the Void", Zone::Hand),
        &[
            (Untapped, 0, false),
            (Untapped, 2, false),
            (Untapped, 3, true),
            (Tapped, 0, true),
            (Absent, 0, true),
        ],
    );
}

/// Prismatic Ending costs {W} for X = 0.
#[test]
fn prismatic_ending_is_offered_when_three_mana_are_available() {
    assert_offers(
        ManaColor::White,
        |scenario| {
            scenario.add_vanilla(P1, 2, 2);
            real_card(scenario, P0, "Prismatic Ending", Zone::Hand)
        },
        &[
            (Untapped, 1, false),
            (Untapped, 2, false),
            (Untapped, 3, true),
            (Tapped, 1, true),
            (Absent, 1, true),
        ],
    );
}

/// With three lands Chalice of the Void is cast for X = 1: {1}{1} raised to three mana.
#[test]
fn chalice_of_the_void_cast_for_one_pays_three_mana() {
    let (mut runner, chalice) = board(Untapped, 3, ManaColor::White, |scenario| {
        real_card(scenario, P0, "Chalice of the Void", Zone::Hand)
    });
    cast(&mut runner, chalice);
    announce_x(&mut runner, 1, 1);
    assert_eq!(runner.state().objects[&chalice].zone, Zone::Stack);
    assert_eq!(untapped_lands(&runner), 0);
    runner.advance_until_stack_empty();
    let entered = &runner.state().objects[&chalice];
    assert_eq!(entered.zone, Zone::Battlefield);
    assert_eq!(
        entered
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".to_string())),
        Some(&1)
    );
}

/// Fall of the Titans costs {R} for X = 0, printed ({X}{X}{R}) or with surge ({X}{R}). A Shock
/// under Trinisphere takes three of the lands first and turns surge on.
#[test]
fn fall_of_the_titans_surge_counts_trinisphere() {
    for (lands, expected) in [(5, false), (6, true)] {
        let (mut runner, (shock, fall)) = board(Untapped, lands, ManaColor::Red, |scenario| {
            (
                real_card(scenario, P0, "Shock", Zone::Hand),
                real_card(scenario, P0, "Fall of the Titans", Zone::Hand),
            )
        });
        cast(&mut runner, shock);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("P1 is a legal target");
        runner.advance_until_stack_empty();
        assert_eq!(untapped_lands(&runner), lands - 3);
        assert_eq!(offered(&runner, fall), expected, "{lands} lands");
    }
}

fn street_spasm(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand(P0, "Street Spasm", true)
        .from_oracle_text_with_keywords(&["overload"], STREET_SPASM)
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{R}"))
        .id()
}

/// Street Spasm's printed cost needs a creature to target, so against an empty board only its
/// overload cost ({X}{X}{R}{R}, {R}{R} for X = 0) can be cast (CR 702.96b).
#[test]
fn street_spasm_overload_counts_trinisphere() {
    assert_offers(
        ManaColor::Red,
        street_spasm,
        &[(Untapped, 2, false), (Untapped, 3, true), (Absent, 2, true)],
    );
}

#[test]
fn street_spasm_overloaded_for_zero_pays_three_mana() {
    let (mut runner, spasm) = board(Untapped, 3, ManaColor::Red, street_spasm);
    cast(&mut runner, spasm);
    assert_choice(&runner, AlternativeCastKeyword::Overload);
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("overload is payable");
    announce_x(&mut runner, 0, 0);
    assert_eq!(runner.state().objects[&spasm].zone, Zone::Stack);
    assert_eq!(untapped_lands(&runner), 0);
}

/// Emblazoned Golem ({2}, "Kicker {X}") costs {2} kicked for X = 0 as well as unkicked.
#[test]
fn emblazoned_golem_kicked_for_x_counts_trinisphere() {
    assert_offers(
        ManaColor::Red,
        |scenario| real_card(scenario, P0, "Emblazoned Golem", Zone::Hand),
        &[(Untapped, 2, false), (Untapped, 3, true), (Absent, 2, true)],
    );
}

/// Broodguard Elite costs {G}{G} for X = 0, or {G} with warp ({X}{G}). Defiler of Vigor's
/// reduction comes before Trinisphere's effect (CR 601.2f).
#[test]
fn broodguard_elite_with_defiler_of_vigor_counts_trinisphere() {
    assert_offers(
        ManaColor::Green,
        |scenario| {
            real_card(scenario, P0, "Defiler of Vigor", Zone::Battlefield);
            scenario
                .add_creature_to_hand(P0, "Broodguard Elite", 0, 0)
                .from_oracle_text_with_keywords(&["warp"], BROODGUARD_ELITE)
                .with_mana_cost(parse_mtgjson_mana_cost("{X}{G}{G}"))
                .with_subtypes(vec!["Insect", "Knight"])
                .with_color(vec![ManaColor::Green])
                .id()
        },
        &[(Untapped, 2, false), (Untapped, 3, true), (Absent, 1, true)],
    );
}

/// Lantern Flare in hand, a creature to target, and a Mountain.
fn lantern_flare(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_vanilla(P1, 2, 2);
    scenario
        .add_spell_to_hand(P0, "Lantern Flare", true)
        .from_oracle_text_with_keywords(&["cleave"], LANTERN_FLARE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id()
}

/// Lantern Flare costs {1}{W}, or {R}{W} for X = 0 with cleave ({X}{R}{W}). A Mountain stands
/// beside the Plains each row counts.
#[test]
fn lantern_flare_cleave_counts_trinisphere() {
    assert_offers(
        ManaColor::White,
        lantern_flare,
        &[(Untapped, 1, false), (Untapped, 2, true), (Absent, 1, true)],
    );
}

/// [`board`] with Nyxborn Hydra in P0's graveyard and Muldrotha, the Gravetide.
fn nyxborn_hydra_board(
    trinisphere: Trinisphere,
    lands: usize,
    others: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId) {
    let (mut runner, hydra) = board(trinisphere, lands, ManaColor::Green, |scenario| {
        real_card(scenario, P0, "Muldrotha, the Gravetide", Zone::Battlefield);
        others(scenario);
        scenario
            .add_creature_to_graveyard(P0, "Nyxborn Hydra", 0, 1)
            .from_oracle_text_with_keywords(&["bestow", "reach", "trample"], NYXBORN_HYDRA)
            .with_mana_cost(parse_mtgjson_mana_cost("{X}{G}"))
            .with_subtypes(vec!["Hydra"])
            .id()
    });
    // The graveyard builder makes a Creature; Nyxborn Hydra is an Enchantment Creature.
    let object = runner.state_mut().objects.get_mut(&hydra).unwrap();
    object.card_types.core_types.push(CoreType::Enchantment);
    object.base_card_types = object.card_types.clone();
    (runner, hydra)
}

/// Muldrotha, the Gravetide lets P0 cast Nyxborn Hydra from the graveyard: for {G} with X = 0, or
/// bestowed on Muldrotha for {G}{G} (CR 702.103a). With Lurrus of the Dream-Den as a second
/// permission, bestow is an option of its own.
#[test]
fn nyxborn_hydra_bestowed_from_the_graveyard_counts_trinisphere() {
    for lurrus in [false, true] {
        for (trinisphere, lands, expected) in
            [(Untapped, 2, false), (Untapped, 3, true), (Absent, 1, true)]
        {
            let (runner, hydra) = nyxborn_hydra_board(trinisphere, lands, |scenario| {
                if lurrus {
                    real_card(scenario, P0, "Lurrus of the Dream-Den", Zone::Battlefield);
                }
            });
            assert_eq!(
                offered(&runner, hydra),
                expected,
                "Trinisphere {trinisphere:?}, {lands} lands, Lurrus {lurrus}"
            );
        }
    }
}

fn ironworks(scenario: &mut GameScenario) -> ObjectId {
    real_card(scenario, P0, "Krark-Clan Ironworks", Zone::Battlefield)
}

/// Krark-Clan Ironworks ("Sacrifice an artifact: Add {C}{C}.") can sacrifice itself for the
/// generic mana Trinisphere adds, so two Mountains pay {1}{R}{R} (CR 601.2g).
#[test]
fn street_spasm_overloaded_with_krark_clan_ironworks_under_trinisphere() {
    let (runner, spasm) = board(Untapped, 2, ManaColor::Red, street_spasm);
    assert!(!offered(&runner, spasm));

    let (mut runner, (spasm, ironworks)) = board(Untapped, 2, ManaColor::Red, |scenario| {
        (street_spasm(scenario), ironworks(scenario))
    });
    assert!(offered(&runner, spasm));
    cast(&mut runner, spasm);
    assert_choice(&runner, AlternativeCastKeyword::Overload);
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("overload is payable");
    announce_x(&mut runner, 0, 1);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: ironworks,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a mana ability can be activated during payment");
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![ironworks],
            })
            .expect("Krark-Clan Ironworks is an artifact");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("the cost is payable");
    assert_eq!(runner.state().objects[&spasm].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&ironworks].zone, Zone::Graveyard);
    assert_eq!(untapped_lands(&runner), 0);
}

/// Two Forests and Krark-Clan Ironworks pay {1}{G}{G}.
#[test]
fn nyxborn_hydra_bestowed_with_krark_clan_ironworks_under_trinisphere() {
    let (mut runner, hydra) = nyxborn_hydra_board(Untapped, 2, |scenario| {
        ironworks(scenario);
    });
    assert!(offered(&runner, hydra));
    cast(&mut runner, hydra);
    assert_choice(&runner, AlternativeCastKeyword::Bestow);
}

/// A Plains, a Mountain and Krark-Clan Ironworks make four mana, so the cleave cost {X}{R}{W} is
/// payable for X up to 2. Only a cleaved cast announces X.
#[test]
fn lantern_flare_cleaved_with_krark_clan_ironworks_under_trinisphere() {
    let (mut runner, flare) = board(Untapped, 1, ManaColor::White, |scenario| {
        ironworks(scenario);
        lantern_flare(scenario)
    });
    assert!(offered(&runner, flare));
    cast(&mut runner, flare);
    announce_x(&mut runner, 0, 2);
}

/// Improvise pays generic mana of the total cost (CR 702.126a), which Trinisphere raises from {B}
/// to {2}{B}.
#[test]
fn battle_at_the_bridge_improvised_under_trinisphere_is_offered() {
    assert_offered_with_help(ManaColor::Black, 2, |scenario, artifacts| {
        scenario.add_vanilla(P1, 2, 2);
        for _ in 0..artifacts {
            real_card(scenario, P0, "Darksteel Relic", Zone::Battlefield);
        }
        sorcery(
            scenario,
            "Battle at the Bridge",
            "improvise",
            BATTLE_AT_THE_BRIDGE,
            "{X}{B}",
        )
    });
}

/// Delve pays generic mana of the total cost (CR 702.66a).
#[test]
fn delve_too_deep_delved_under_trinisphere_is_offered() {
    assert_offered_with_help(ManaColor::Black, 2, |scenario, graveyard| {
        scenario.add_vanilla(P1, 2, 2);
        for _ in 0..graveyard {
            real_card(scenario, P0, "Shock", Zone::Graveyard);
        }
        sorcery(
            scenario,
            "Delve too Deep",
            "delve",
            DELVE_TOO_DEEP,
            "{X}{B}",
        )
    });
}

/// With assist another player may pay generic mana of the total cost (CR 702.132a).
#[test]
fn the_crowd_goes_wild_assisted_under_trinisphere_is_offered() {
    assert_offered_with_help(ManaColor::Green, 2, |scenario, lands| {
        for _ in 0..lands {
            scenario.add_basic_land(P1, ManaColor::Green);
        }
        sorcery(
            scenario,
            "The Crowd Goes Wild",
            "assist",
            THE_CROWD_GOES_WILD,
            "{X}{G}",
        )
    });
}

/// Blaze's cost ({X}{R}) contains {X}, so Rosheen Meanderer's mana may pay for it (CR 106.6).
#[test]
fn blaze_paid_with_rosheen_meanderer_under_trinisphere_is_offered() {
    assert_offered_with_help(ManaColor::Red, 1, |scenario, rosheens| {
        for _ in 0..rosheens {
            scenario
                .add_creature(P0, "Rosheen Meanderer", 4, 4)
                .from_oracle_text(ROSHEEN_MEANDERER)
                .with_mana_cost(parse_mtgjson_mana_cost("{3}{R/G}"))
                .with_subtypes(vec!["Giant", "Shaman"])
                .as_legendary();
        }
        real_card(scenario, P0, "Blaze", Zone::Hand)
    });
}
