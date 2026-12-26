//! Trinisphere ("As long as this artifact is untapped, each spell that would cost less than three
//! mana to cast costs three mana to cast.") and spells with {X} in a cost.
//!
//! CR 601.2b announces X before CR 601.2f determines the total cost, so whatever X is announced,
//! Chalice of the Void ({X}{X}) and Prismatic Ending ({X}{W}) cost at least three mana under an
//! untapped Trinisphere, and with two mana neither can be cast (CR 601.2h). The offer is withheld
//! when the payment planner's refusal of the lowest X is final. Where a player may pay by hand
//! with mana the planner doesn't count, the offer stays as it is without the cost floor.

use engine::ai_support::legal_actions;
use engine::game::casting::can_cast_object_now;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::{load_deck_into_state, DeckEntry, DeckPayload, PlayerDeckPayload};
use engine::game::mana_sources::{
    activatable_mana_actions_for_player, activatable_mana_source_selections,
};
use engine::game::object_reads::Reader;
use engine::game::planechase::{active_plane, reveal_starting_plane};
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, CastingVariant, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType};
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
const WORLDSOUL_COLOSSUS: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nThis creature enters with X +1/+1 counters on it.";
const LEAFKIN_DRUID: &str =
    "{T}: Add {G}. If you control four or more creatures, add {G}{G} instead.";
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

/// Casts `spell` for its `option` cost, which must be on offer by name beside the normal one.
fn choose_option(runner: &mut GameRunner, spell: ObjectId, option: AlternativeCastKeyword) {
    cast(runner, spell);
    assert_choice(runner, option);
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("the option can be chosen");
}

/// Completes a cast with X = 0 and the first legal targets, if any. No other question may come up.
fn complete_for_zero(runner: &mut GameRunner, spell: ObjectId) {
    while runner.state().objects[&spell].zone != Zone::Stack
        || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    {
        let action = match &runner.state().waiting_for {
            WaitingFor::ChooseXValue { min, .. } => {
                assert_eq!(*min, 0);
                GameAction::ChooseX { value: 0 }
            }
            WaitingFor::TargetSelection { .. } => legal_actions(runner.state())
                .into_iter()
                .find(|action| !matches!(action, GameAction::CancelCast))
                .expect("a target, or none, can be chosen"),
            other => panic!("unexpected question {other:?}"),
        };
        runner.act(action).expect("the cast goes on");
    }
}

/// Pays for `spell` by sacrificing Krark-Clan Ironworks to itself, and with lands for the rest.
fn pay_with_ironworks(runner: &mut GameRunner, spell: ObjectId, ironworks: ObjectId) {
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
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&ironworks].zone, Zone::Graveyard);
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
        if expected {
            choose_option(&mut runner, fall, AlternativeCastKeyword::Surge);
            complete_for_zero(&mut runner, fall);
            assert_eq!(untapped_lands(&runner), 0);
        }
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
    choose_option(&mut runner, spasm, AlternativeCastKeyword::Overload);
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

#[test]
fn emblazoned_golem_kicked_for_zero_pays_three_mana() {
    let (mut runner, golem) = board(Untapped, 3, ManaColor::Red, |scenario| {
        real_card(scenario, P0, "Emblazoned Golem", Zone::Hand)
    });
    cast(&mut runner, golem);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ));
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the kicker is payable");
    announce_x(&mut runner, 0, 1);
    assert_eq!(runner.state().objects[&golem].zone, Zone::Stack);
    assert_eq!(untapped_lands(&runner), 0);
}

fn broodguard_elite(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Broodguard Elite", 0, 0)
        .from_oracle_text_with_keywords(&["warp"], BROODGUARD_ELITE)
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{G}{G}"))
        .with_subtypes(vec!["Insect", "Knight"])
        .with_color(vec![ManaColor::Green])
        .id()
}

#[test]
fn broodguard_elite_warped_for_zero_pays_three_mana() {
    let (mut runner, elite) = board(Untapped, 3, ManaColor::Green, broodguard_elite);
    choose_option(&mut runner, elite, AlternativeCastKeyword::Warp);
    complete_for_zero(&mut runner, elite);
    assert_eq!(untapped_lands(&runner), 0);
}

/// Broodguard Elite costs {G}{G} for X = 0, or {G} with warp ({X}{G}). Defiler of Vigor's
/// reduction comes before Trinisphere's effect (CR 601.2f), so warp with 2 life paid still costs
/// three mana.
#[test]
fn broodguard_elite_with_defiler_of_vigor_counts_trinisphere() {
    let cards = |scenario: &mut GameScenario| {
        real_card(scenario, P0, "Defiler of Vigor", Zone::Battlefield);
        broodguard_elite(scenario)
    };
    assert_offers(
        ManaColor::Green,
        cards,
        &[(Untapped, 2, false), (Untapped, 3, true), (Absent, 1, true)],
    );

    let (mut runner, elite) = board(Untapped, 3, ManaColor::Green, cards);
    let life = runner.state().players[0].life;
    choose_option(&mut runner, elite, AlternativeCastKeyword::Warp);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DefilerPayment { .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("2 life can be paid");
    complete_for_zero(&mut runner, elite);
    assert_eq!(runner.state().players[0].life, life - 2);
    assert_eq!(untapped_lands(&runner), 0);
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

#[test]
fn lantern_flare_cleaved_for_zero_pays_three_mana() {
    let (mut runner, flare) = board(Untapped, 2, ManaColor::White, lantern_flare);
    choose_option(&mut runner, flare, AlternativeCastKeyword::Cleave);
    complete_for_zero(&mut runner, flare);
    assert_eq!(untapped_lands(&runner), 0);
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

/// How the cast from the graveyard is announced.
#[derive(Clone, Copy, Debug, PartialEq)]
enum HydraCast {
    /// Under Muldrotha, the Gravetide alone: one option, with a prompt for the bestow cost.
    Prompt,
    /// With Lurrus of the Dream-Den as a second permission: a menu that names the permission of
    /// each option.
    LurrusOption,
}

/// Casts Nyxborn Hydra up to its bestow option, which it chooses if there is one. Its creature
/// cast ({X}{G}) must always be on offer. Two Forests and Shaman of Forgotten Ways pay for that,
/// but the Shaman's mana can't be spent on the bestowed Aura.
fn choose_bestow(announced: HydraCast, lands: usize) -> (GameRunner, ObjectId, bool) {
    let (mut runner, hydra) = nyxborn_hydra_board(Untapped, lands, |scenario| {
        real_card(scenario, P0, "Shaman of Forgotten Ways", Zone::Battlefield);
        if announced == HydraCast::LurrusOption {
            real_card(scenario, P0, "Lurrus of the Dream-Den", Zone::Battlefield);
        }
    });
    assert!(offered(&runner, hydra));
    cast(&mut runner, hydra);
    let answer = match (announced, runner.state().waiting_for.clone()) {
        (HydraCast::LurrusOption, WaitingFor::CastingVariantChoice { options, .. }) => {
            assert!(options.iter().any(|option| matches!(
                option.variant,
                CastingVariant::GraveyardPermission { .. }
            )));
            let lurrus = runner
                .state()
                .objects
                .values()
                .find(|object| object.name == "Lurrus of the Dream-Den")
                .expect("Lurrus is on the battlefield")
                .id;
            options
                .iter()
                .position(|option| {
                    option.variant == CastingVariant::Bestow
                        && option.authority.as_ref().is_some_and(|authority| {
                            authority.announcement.permission.source == lurrus
                        })
                })
                .map(|index| GameAction::ChooseCastingVariant { index })
        }
        (HydraCast::Prompt, WaitingFor::AlternativeCastChoice { keyword, .. }) => {
            assert_eq!(keyword, AlternativeCastKeyword::Bestow);
            Some(GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            })
        }
        // Without the bestow option Muldrotha's only question is the permanent type.
        (HydraCast::Prompt, WaitingFor::ChoosePermanentTypeSlot { .. }) => None,
        (_, prompt) => panic!("unexpected prompt {prompt:?}"),
    };
    let bestowed = answer.is_some();
    if let Some(answer) = answer {
        runner.act(answer).expect("the option can be chosen");
    }
    (runner, hydra, bestowed)
}

/// Each option is priced by itself: with two Forests the bestow cost, {X}{G}{G} and at least
/// three mana under Trinisphere, isn't on offer beside the payable creature cast. With three
/// Forests it is, and the bestowed Hydra resolves as an Aura (CR 702.103b).
fn assert_bestow_is_offered_only_when_payable(announced: HydraCast) {
    let (_, _, bestowed) = choose_bestow(announced, 2);
    assert!(!bestowed);

    let (mut runner, hydra, bestowed) = choose_bestow(announced, 3);
    assert!(bestowed);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ChoosePermanentTypeSlot { .. }
    ) {
        runner
            .act(GameAction::ChoosePermanentTypeSlot {
                slot: CoreType::Enchantment,
            })
            .expect("the bestowed spell is an enchantment");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    runner
        .choose_first_legal_target()
        .expect("P0 has creatures to enchant");
    announce_x(&mut runner, 0, 1);
    assert_eq!(runner.state().objects[&hydra].zone, Zone::Stack);
    assert_eq!(untapped_lands(&runner), 0);
    runner.advance_until_stack_empty();
    let aura = &runner.state().objects[&hydra];
    assert_eq!(aura.zone, Zone::Battlefield);
    assert!(aura.attached_to.is_some());
}

#[test]
fn nyxborn_hydra_bestow_prompt_opens_only_when_bestow_is_payable() {
    assert_bestow_is_offered_only_when_payable(HydraCast::Prompt);
}

#[test]
fn nyxborn_hydra_bestow_option_under_lurrus_is_listed_only_when_payable() {
    assert_bestow_is_offered_only_when_payable(HydraCast::LurrusOption);
}

/// Without the Shaman neither cast is payable with two Forests, and one is with three.
#[test]
fn nyxborn_hydra_from_the_graveyard_counts_trinisphere() {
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
    choose_option(&mut runner, spasm, AlternativeCastKeyword::Overload);
    announce_x(&mut runner, 0, 1);
    pay_with_ironworks(&mut runner, spasm, ironworks);
    assert_eq!(untapped_lands(&runner), 0);
}

/// Two Forests and Krark-Clan Ironworks pay {1}{G}{G}.
#[test]
fn nyxborn_hydra_bestowed_with_krark_clan_ironworks_under_trinisphere() {
    let mut works = None;
    let (mut runner, hydra) = nyxborn_hydra_board(Untapped, 2, |scenario| {
        works = Some(ironworks(scenario));
    });
    choose_option(&mut runner, hydra, AlternativeCastKeyword::Bestow);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ChoosePermanentTypeSlot { .. }
    ) {
        runner
            .act(GameAction::ChoosePermanentTypeSlot {
                slot: CoreType::Enchantment,
            })
            .expect("the bestowed spell is an enchantment");
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .choose_first_legal_target()
            .expect("Muldrotha can be enchanted");
    }
    announce_x(&mut runner, 0, 2);
    pay_with_ironworks(&mut runner, hydra, works.unwrap());
}

/// A Plains, a Mountain and Krark-Clan Ironworks make four mana, so the cleave cost {X}{R}{W} is
/// payable for X up to 2. Only a cleaved cast announces X.
#[test]
fn lantern_flare_cleaved_with_krark_clan_ironworks_under_trinisphere() {
    let (mut runner, (works, flare)) = board(Untapped, 1, ManaColor::White, |scenario| {
        (ironworks(scenario), lantern_flare(scenario))
    });
    assert!(offered(&runner, flare));
    cast(&mut runner, flare);
    announce_x(&mut runner, 0, 2);
    pay_with_ironworks(&mut runner, flare, works);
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

/// Worldsoul Colossus ({X}{G}{W}) under Trinisphere: by convoke Boreal Druid ("{T}: Add {C}.")
/// pays {G} and a white creature {W} (CR 702.51a), and the Island pays {1}.
#[test]
fn worldsoul_colossus_convoked_with_a_mana_creature_under_trinisphere() {
    let (mut runner, (colossus, druid, lions)) = board(Untapped, 1, ManaColor::Blue, |scenario| {
        let colossus = scenario
            .add_creature_to_hand(P0, "Worldsoul Colossus", 0, 0)
            .from_oracle_text_with_keywords(&["convoke"], WORLDSOUL_COLOSSUS)
            .with_mana_cost(parse_mtgjson_mana_cost("{X}{G}{W}"))
            .id();
        let druid = scenario
            .add_creature(P0, "Boreal Druid", 1, 1)
            .from_oracle_text("{T}: Add {C}.")
            .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
            .with_color(vec![ManaColor::Green])
            .id();
        let lions = real_card(scenario, P0, "Savannah Lions", Zone::Battlefield);
        (colossus, druid, lions)
    });
    assert!(offered(&runner, colossus));
    cast(&mut runner, colossus);
    announce_x(&mut runner, 0, 1);
    for (creature, color) in [(druid, ManaType::Green), (lions, ManaType::White)] {
        runner
            .act(GameAction::TapForConvoke {
                object_id: creature,
                mana_type: color,
            })
            .expect("convoke taps an untapped creature");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("the cost is payable");
    assert_eq!(runner.state().objects[&colossus].zone, Zone::Stack);
    assert_eq!(untapped_lands(&runner), 0);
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

/// The arguments of [`offered_beside`].
type ManaBoard<'a> = (&'a str, (usize, ManaColor), usize, &'a [(&'a str, Zone)]);

/// Whether `spell` in P0's hand is offered under an untapped Trinisphere, beside `lands` basics of
/// `color`, `creatures` vanilla creatures and the named `others`. P1 has a creature to target.
fn offered_beside(
    spell: &str,
    (lands, color): (usize, ManaColor),
    creatures: usize,
    others: &[(&str, Zone)],
) -> bool {
    let (mut runner, (spell, placed)) = board(Untapped, lands, color, |scenario| {
        scenario.add_vanilla(P1, 2, 2);
        for _ in 0..creatures {
            scenario.add_vanilla(P0, 1, 1);
        }
        let placed: Vec<_> = others
            .iter()
            .map(|&(name, zone)| real_card(scenario, P0, name, zone))
            .collect();
        let spell = match spell {
            "Battle at the Bridge" => {
                sorcery(scenario, spell, "improvise", BATTLE_AT_THE_BRIDGE, "{X}{B}")
            }
            "Delve too Deep" => sorcery(scenario, spell, "delve", DELVE_TOO_DEEP, "{X}{B}"),
            _ => real_card(scenario, P0, spell, Zone::Hand),
        };
        (spell, placed)
    });
    // Nyx Lotus enters tapped.
    for id in placed {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = false;
    }
    offered(&runner, spell)
}

/// A player may activate mana abilities as often as they can while paying (CR 601.2g), and some
/// aren't on the battlefield. Each board makes the three mana Trinisphere asks for.
#[test]
fn x_spells_are_offered_when_repeated_or_hand_mana_abilities_pay_three() {
    use Zone::{Battlefield, Graveyard, Hand};
    const RED: ManaColor = ManaColor::Red;
    const BLACK: ManaColor = ManaColor::Black;
    let chalice = "Chalice of the Void";
    let bridge = "Battle at the Bridge";
    let relic = ("Darksteel Relic", Battlefield);
    let rows: &[ManaBoard] = &[
        (chalice, (0, RED), 2, &[("Ashnod's Altar", Battlefield)]),
        (
            chalice,
            (0, RED),
            0,
            &[("Krark-Clan Ironworks", Battlefield), relic],
        ),
        (chalice, (2, RED), 0, &[("Simian Spirit Guide", Hand)]),
        (
            chalice,
            (0, RED),
            0,
            &[
                ("Urza, Lord High Artificer", Battlefield),
                relic,
                relic,
                relic,
            ],
        ),
        (chalice, (0, RED), 0, &[("Treasonous Ogre", Battlefield)]),
        ("Blaze", (1, RED), 2, &[("Phyrexian Altar", Battlefield)]),
        // {X}{G}{G} less Defiler of Vigor's {G}: three sacrifices, Defiler of Vigor included.
        (
            "Primordial Hydra",
            (0, RED),
            2,
            &[
                ("Defiler of Vigor", Battlefield),
                ("Phyrexian Altar", Battlefield),
            ],
        ),
        // {X}{2}{G}, which Trinisphere doesn't raise, less Defiler of Vigor's {G}, which it does.
        (
            "Fractal Harness",
            (0, RED),
            1,
            &[
                ("Defiler of Vigor", Battlefield),
                ("Ashnod's Altar", Battlefield),
            ],
        ),
        // Blood Pet taps for one mana and is then sacrificed for {B}.
        (
            chalice,
            (1, ManaColor::Green),
            0,
            &[("Cryptolith Rite", Battlefield), ("Blood Pet", Battlefield)],
        ),
        // Two activations kick Emblazoned Golem with X = 0.
        (
            "Emblazoned Golem",
            (0, RED),
            0,
            &[("Krark-Clan Ironworks", Battlefield), relic],
        ),
        // Improvise and delve pay {1} beside a sacrificed creature's mana.
        (
            bridge,
            (1, BLACK),
            0,
            &[relic, ("Skirk Prospector", Battlefield)],
        ),
        (
            "Delve too Deep",
            (1, BLACK),
            0,
            &[("Shock", Graveyard), ("Skirk Prospector", Battlefield)],
        ),
        (
            bridge,
            (0, BLACK),
            1,
            &[relic, ("Phyrexian Tower", Battlefield)],
        ),
        // Sacrificed, Crystal Vein adds {C}{C}.
        (chalice, (1, RED), 0, &[("Crystal Vein", Battlefield)]),
        // Selvala, Heart of the Wilds adds two mana for {G}.
        (
            chalice,
            (2, ManaColor::Green),
            0,
            &[("Selvala, Heart of the Wilds", Battlefield)],
        ),
        // Ashnod's Altar's {C} pays for Dimir Signet's {U}{B}.
        (
            chalice,
            (0, RED),
            1,
            &[
                ("Ashnod's Altar", Battlefield),
                ("Dimir Signet", Battlefield),
            ],
        ),
        // Lotus Petal is sacrificed and then exiled for Molt Tender's mana.
        (
            chalice,
            (1, RED),
            0,
            &[("Lotus Petal", Battlefield), ("Molt Tender", Battlefield)],
        ),
        // The creature sacrificed for {B}{B} is exiled for Molt Tender's mana.
        (
            chalice,
            (0, RED),
            1,
            &[
                ("Phyrexian Tower", Battlefield),
                ("Molt Tender", Battlefield),
            ],
        ),
        // Krark-Clan Ironworks pays {1} of {1}{B}{B}, and K'rrik lets its player pay 4 life.
        (
            "Torment of Hailfire",
            (0, RED),
            0,
            &[
                ("K'rrik, Son of Yawgmoth", Battlefield),
                ("Krark-Clan Ironworks", Battlefield),
            ],
        ),
        // The Island's {U} is spent as {R}, Krark-Clan Ironworks' {C}{C} as the rest.
        (
            "Blaze",
            (1, ManaColor::Blue),
            0,
            &[
                ("Mycosynth Lattice", Battlefield),
                ("Krark-Clan Ironworks", Battlefield),
            ],
        ),
        // Two Islands each pay {1} to activate a Prophetic Prism, and the Prisms add {G}{G}.
        (
            "Primordial Hydra",
            (3, ManaColor::Blue),
            0,
            &[
                ("Prophetic Prism", Battlefield),
                ("Prophetic Prism", Battlefield),
            ],
        ),
        // Celestial Prism costs {2} and adds one mana; the other three make the mana.
        (
            chalice,
            (2, ManaColor::Blue),
            0,
            &[
                ("Celestial Prism", Battlefield),
                ("Lotus Petal", Battlefield),
            ],
        ),
        // Cabal Coffers costs {2} and adds {B}; the other three make the mana.
        (
            chalice,
            (1, BLACK),
            0,
            &[
                ("Cabal Coffers", Battlefield),
                ("Star Compass", Battlefield),
                ("Coalition Relic", Battlefield),
            ],
        ),
        // One of the three Islands pays for the {R}.
        (
            "Blaze",
            (3, ManaColor::Blue),
            0,
            &[("Prophetic Prism", Battlefield)],
        ),
        // Another land's mana can pay the {1} of Study Hall's second ability, which then adds
        // no more than it costs.
        (
            "Blaze",
            (0, RED),
            0,
            &[
                ("Shivan Reef", Battlefield),
                ("Reflecting Pool", Battlefield),
                ("Study Hall", Battlefield),
            ],
        ),
        // Gaea's Cradle counts Blood Pet and the other creature before Blood Pet is sacrificed.
        (
            chalice,
            (0, RED),
            1,
            &[("Gaea's Cradle", Battlefield), ("Blood Pet", Battlefield)],
        ),
        // Mox Opal's metalcraft counts Lotus Petal before it is sacrificed.
        (
            chalice,
            (1, RED),
            0,
            &[
                ("Mox Opal", Battlefield),
                ("Lotus Petal", Battlefield),
                relic,
            ],
        ),
        // Mana Confluence adds {R}, and Nyx Lotus {G}{G}{G} for Leatherback Baloth's devotion.
        (
            "Blaze",
            (0, RED),
            0,
            &[
                ("Nyx Lotus", Battlefield),
                ("Mana Confluence", Battlefield),
                ("Leatherback Baloth", Battlefield),
                ("Raging Goblin", Battlefield),
            ],
        ),
        // Jeweled Lotus's mana is for a commander, but delve exiles the sacrificed Lotus.
        (
            "Delve too Deep",
            (1, BLACK),
            0,
            &[("Jeweled Lotus", Battlefield), ("Shock", Graveyard)],
        ),
        // Badgermole Cub adds {G} for Shaman of Forgotten Ways, whose mana is for creatures.
        (
            chalice,
            (2, RED),
            0,
            &[
                ("Badgermole Cub", Battlefield),
                ("Shaman of Forgotten Ways", Battlefield),
            ],
        ),
        // Springleaf Drum taps Barbflare Gremlin, which then doubles the Mountain's {R}.
        (
            chalice,
            (1, RED),
            0,
            &[
                ("Barbflare Gremlin", Battlefield),
                ("Springleaf Drum", Battlefield),
            ],
        ),
        // Mana Flare doubles the Forest's {G} and Skirk Prospector adds {R}.
        (
            chalice,
            (1, ManaColor::Green),
            0,
            &[
                ("Mana Flare", Battlefield),
                ("Skirk Prospector", Battlefield),
            ],
        ),
    ];
    let missing: Vec<_> = rows
        .iter()
        .filter(|(spell, lands, creatures, others)| {
            !offered_beside(spell, *lands, *creatures, others)
        })
        .collect();
    assert!(missing.is_empty(), "not offered: {missing:#?}");
}

/// Each board makes at most two mana that can pay for the spell, or none of its color.
#[test]
fn x_spells_are_not_offered_when_every_mana_ability_falls_short_of_three() {
    use Zone::{Battlefield, Hand};
    const RED: ManaColor = ManaColor::Red;
    const BLUE: ManaColor = ManaColor::Blue;
    let chalice = "Chalice of the Void";
    let rows: &[ManaBoard] = &[
        (chalice, (0, RED), 0, &[("Ancient Tomb", Battlefield)]),
        (chalice, (1, BLUE), 0, &[("Shivan Reef", Battlefield)]),
        (chalice, (1, BLUE), 0, &[("Lotus Petal", Battlefield)]),
        (chalice, (0, RED), 0, &[("City of Traitors", Battlefield)]),
        // It isn't an artifact, and P0 has none.
        (
            chalice,
            (2, BLUE),
            0,
            &[("Urza, Lord High Artificer", Battlefield)],
        ),
        // Without a creature, a card in the graveyard, or a creature spell to pay for.
        (chalice, (2, BLUE), 0, &[("Ashnod's Altar", Battlefield)]),
        (chalice, (2, BLUE), 0, &[("Molt Tender", Battlefield)]),
        (
            chalice,
            (2, BLUE),
            0,
            &[("Shaman of Forgotten Ways", Battlefield)],
        ),
        // Mishra's Workshop's mana can't pay for a sorcery.
        ("Blaze", (1, RED), 0, &[("Mishra's Workshop", Battlefield)]),
        // No red mana, however often a creature is sacrificed.
        ("Blaze", (2, BLUE), 3, &[("Ashnod's Altar", Battlefield)]),
        ("Blaze", (2, BLUE), 0, &[("Elvish Spirit Guide", Hand)]),
        (
            "Battle at the Bridge",
            (1, ManaColor::Black),
            0,
            &[("Darksteel Relic", Battlefield)],
        ),
    ];
    for &(spell, lands, creatures, others) in rows {
        assert!(
            !offered_beside(spell, lands, creatures, others),
            "{spell}: {lands:?}, {creatures} creatures, {others:?}"
        );
    }
}

/// [`board`] under an untapped Trinisphere with Chalice of the Void in P0's hand, `lands` Plains
/// and `source`, untapped with `count` counters of `kind`.
fn chalice_beside_counters(
    lands: usize,
    source: &str,
    (kind, count): (&str, u32),
) -> (GameRunner, (ObjectId, ObjectId)) {
    let (mut runner, placed) = board(Untapped, lands, ManaColor::White, |scenario| {
        let chalice = real_card(scenario, P0, "Chalice of the Void", Zone::Hand);
        (chalice, real_card(scenario, P0, source, Zone::Battlefield))
    });
    untap_with_counters(&mut runner, placed.1, kind, count);
    (runner, placed)
}

/// Untap `source` (Peat Bog enters tapped) and replace the counters it entered with by `count`
/// of `kind`.
fn untap_with_counters(runner: &mut GameRunner, source: ObjectId, kind: &str, count: u32) {
    let source = runner.state_mut().objects.get_mut(&source).unwrap();
    source.tapped = false;
    let counters = source.counters_mut(Reader::Outside);
    counters.clear();
    if count > 0 {
        counters.insert(CounterType::Generic(kind.to_string()), count);
    }
}

/// How many counters are removed is chosen as the ability is activated. Mage-Ring Network adds {C}
/// for each, Black Mana Battery one {B} more.
#[test]
fn chalice_of_the_void_is_offered_with_enough_counters_to_remove() {
    for (lands, source, counters) in [
        (0, "Mage-Ring Network", ("storage", 3)),
        (1, "Mage-Ring Network", ("storage", 2)),
        (0, "Bottomless Vault", ("storage", 3)),
        (0, "Black Mana Battery", ("charge", 2)),
        (2, "Black Mana Battery", ("charge", 0)),
        // {T}: Add {C}, which pays for "{1}, Remove X storage counters from this land".
        (0, "Calciform Pools", ("storage", 3)),
    ] {
        let (runner, (chalice, _)) = chalice_beside_counters(lands, source, counters);
        assert!(offered(&runner, chalice), "{lands} lands, {source}");
    }
}

/// Each source adds at most two mana with the counters it has.
#[test]
fn chalice_of_the_void_is_not_offered_with_too_few_counters() {
    for (lands, source, counters) in [
        (0, "Peat Bog", ("depletion", 2)),
        (1, "Gemstone Mine", ("mining", 3)),
        (0, "Everflowing Chalice", ("charge", 2)),
    ] {
        let (runner, (chalice, _)) = chalice_beside_counters(lands, source, counters);
        assert!(!offered(&runner, chalice), "{lands} lands, {source}");
    }
}

/// Hazel of the Rootbloom ("{T}, Pay 2 life, Tap X untapped tokens you control: Add X mana in any
/// combination of colors.") adds three mana with three tokens.
#[test]
fn chalice_of_the_void_is_offered_with_three_tokens_for_hazel_of_the_rootbloom() {
    let (mut runner, (chalice, tokens)) = board(Untapped, 0, ManaColor::White, |scenario| {
        real_card(scenario, P0, "Hazel of the Rootbloom", Zone::Battlefield);
        let tokens = [(); 3].map(|()| scenario.add_vanilla(P0, 1, 1));
        let chalice = real_card(scenario, P0, "Chalice of the Void", Zone::Hand);
        (chalice, tokens)
    });
    for id in tokens {
        runner.state_mut().objects.get_mut(&id).unwrap().is_token = true;
    }
    assert!(offered(&runner, chalice));
}

/// Leafkin Druid adds {G}{G} while Blood Pet, the fourth creature, is on the battlefield.
#[test]
fn chalice_of_the_void_is_offered_with_leafkin_druid_and_blood_pet() {
    let (runner, chalice) = board(Untapped, 0, ManaColor::Green, |scenario| {
        scenario
            .add_creature(P0, "Leafkin Druid", 0, 3)
            .from_oracle_text(LEAFKIN_DRUID);
        real_card(scenario, P0, "Blood Pet", Zone::Battlefield);
        scenario.add_vanilla(P0, 1, 1);
        scenario.add_vanilla(P0, 1, 1);
        real_card(scenario, P0, "Chalice of the Void", Zone::Hand)
    });
    assert!(offered(&runner, chalice));
}

/// Reflecting Pool adds {B} before Peat Bog loses its last counter and is sacrificed.
#[test]
fn black_suns_zenith_is_offered_with_reflecting_pool_and_peat_bog() {
    let (mut runner, (zenith, bog)) = board(Untapped, 0, ManaColor::Black, |scenario| {
        real_card(scenario, P0, "Reflecting Pool", Zone::Battlefield);
        let bog = real_card(scenario, P0, "Peat Bog", Zone::Battlefield);
        (
            real_card(scenario, P0, "Black Sun's Zenith", Zone::Hand),
            bog,
        )
    });
    untap_with_counters(&mut runner, bog, "depletion", 1);
    assert!(offered(&runner, zenith));
}

/// Mage-Ring Network's third ability pays {3} with three storage counters.
#[test]
fn chalice_of_the_void_is_cast_with_three_storage_counters() {
    let (mut runner, (chalice, network)) =
        chalice_beside_counters(0, "Mage-Ring Network", ("storage", 3));
    assert!(offered(&runner, chalice));
    cast(&mut runner, chalice);
    announce_x(&mut runner, 0, 0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    runner
        .act(GameAction::ActivateAbility {
            source_id: network,
            ability_index: 2,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a mana ability can be activated during payment");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayAmountChoice { .. }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SubmitPayAmount { amount: 3 })
        .expect("three storage counters can be removed");
    runner
        .act(GameAction::PassPriority)
        .expect("the cost is payable");
    assert_eq!(runner.state().objects[&chalice].zone, Zone::Stack);
    assert!(runner.state().objects[&network].tapped);
}

/// Activates `source`'s mana ability in the payment step, sacrificing `sacrificed` if it asks.
fn activate_while_paying(runner: &mut GameRunner, source: ObjectId, sacrificed: Option<ObjectId>) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a mana ability can be activated during payment");
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        runner
            .act(GameAction::SelectCards {
                cards: sacrificed.into_iter().collect(),
            })
            .expect("the sacrifice is legal");
    }
}

/// Chalice of the Void is cast for X = 0 with both of Krark-Clan Ironworks' sacrifices.
#[test]
fn chalice_of_the_void_is_cast_with_two_krark_clan_ironworks_sacrifices() {
    let (mut runner, (chalice, ironworks, relic)) =
        board(Untapped, 0, ManaColor::White, |scenario| {
            (
                real_card(scenario, P0, "Chalice of the Void", Zone::Hand),
                ironworks(scenario),
                real_card(scenario, P0, "Darksteel Relic", Zone::Battlefield),
            )
        });
    assert!(offered(&runner, chalice));
    cast(&mut runner, chalice);
    announce_x(&mut runner, 0, 0);
    activate_while_paying(&mut runner, ironworks, Some(relic));
    activate_while_paying(&mut runner, ironworks, Some(ironworks));
    runner
        .act(GameAction::PassPriority)
        .expect("the cost is payable");
    assert_eq!(runner.state().objects[&chalice].zone, Zone::Stack);
}

/// Chalice of the Void is cast for X = 0 with two lands and Simian Spirit Guide's {R}.
#[test]
fn chalice_of_the_void_is_cast_with_simian_spirit_guide() {
    let (mut runner, (chalice, guide)) = board(Untapped, 2, ManaColor::White, |scenario| {
        (
            real_card(scenario, P0, "Chalice of the Void", Zone::Hand),
            real_card(scenario, P0, "Simian Spirit Guide", Zone::Hand),
        )
    });
    assert!(offered(&runner, chalice));
    cast(&mut runner, chalice);
    announce_x(&mut runner, 0, 0);
    activate_while_paying(&mut runner, guide, None);
    runner
        .act(GameAction::PassPriority)
        .expect("the cost is payable");
    assert_eq!(runner.state().objects[&chalice].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&guide].zone, Zone::Exile);
    assert_eq!(untapped_lands(&runner), 0);
}

/// Emblazoned Golem kicked for X = 0 costs {2}, raised to {3}.
#[test]
fn emblazoned_golem_is_kicked_with_two_krark_clan_ironworks_sacrifices() {
    let (mut runner, (golem, ironworks, relic)) =
        board(Untapped, 0, ManaColor::White, |scenario| {
            (
                real_card(scenario, P0, "Emblazoned Golem", Zone::Hand),
                ironworks(scenario),
                real_card(scenario, P0, "Darksteel Relic", Zone::Battlefield),
            )
        });
    assert!(offered(&runner, golem));
    cast(&mut runner, golem);
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the kicker is on offer");
    announce_x(&mut runner, 0, 0);
    activate_while_paying(&mut runner, ironworks, Some(relic));
    activate_while_paying(&mut runner, ironworks, Some(ironworks));
    runner
        .act(GameAction::PassPriority)
        .expect("the cost is payable");
    assert_eq!(runner.state().objects[&golem].zone, Zone::Stack);
}

/// Badgermole Cub ("Whenever you tap a creature for mana, add an additional {G}."), Mana
/// Reflection ("If you tap a permanent for mana, it produces twice as much") and Manabarbs add
/// nothing to P0's payment under P1's control, nor does Badgermole Cub for a land.
#[test]
fn chalice_of_the_void_is_not_offered_for_mana_effects_that_cannot_apply() {
    for (controller, card, elves, lands, expected) in [
        (P1, "Badgermole Cub", 0, 2, false),
        (P1, "Badgermole Cub", 1, 1, false),
        (P1, "Badgermole Cub", 0, 3, true),
        (P1, "Mana Reflection", 0, 2, false),
        (P1, "Manabarbs", 0, 2, false),
        (P1, "Barbflare Gremlin", 0, 2, false),
        (P1, "Mirari's Wake", 0, 2, false),
        (P1, "Virtue of Strength", 0, 2, false),
        (P1, "Ashnod's Altar", 0, 2, false),
        (P0, "Barbflare Gremlin", 0, 2, false),
        // For lands that add {C}, for a monarch, for Forests, and for nonland permanents.
        (P0, "Ultima, Origin of Oblivion", 0, 2, false),
        (P0, "Regal Behemoth", 0, 2, false),
        (P0, "Vernal Bloom", 0, 2, false),
        (P0, "Kinnan, Bonder Prodigy", 0, 2, false),
        (P0, "Badgermole Cub", 0, 2, false),
        (P0, "Badgermole Cub", 1, 1, true),
        (P0, "Mana Reflection", 0, 2, true),
    ] {
        let (runner, chalice) = board(Untapped, lands, ManaColor::White, |scenario| {
            real_card(scenario, controller, card, Zone::Battlefield);
            for _ in 0..elves {
                real_card(scenario, P0, "Llanowar Elves", Zone::Battlefield);
            }
            real_card(scenario, P0, "Chalice of the Void", Zone::Hand)
        });
        assert_eq!(
            offered(&runner, chalice),
            expected,
            "{card} of {controller:?}, {elves} Llanowar Elves, {lands} lands"
        );
    }
}

/// Mana Flare ("Whenever a player taps a land for mana, that player adds one mana of any type
/// that land produced.") helps every player. Mishra's Workshop's own mana can't pay for Blaze, a
/// sorcery, but the {C} it adds can, and with two from the Mountain that makes three (CR 605.4a).
#[test]
fn blaze_is_offered_with_mana_flare_of_either_player() {
    for (flare, expected) in [(Some(P0), true), (Some(P1), true), (None, false)] {
        let (runner, blaze) = board(Untapped, 1, ManaColor::Red, |scenario| {
            real_card(scenario, P0, "Mishra's Workshop", Zone::Battlefield);
            if let Some(controller) = flare {
                real_card(scenario, controller, "Mana Flare", Zone::Battlefield);
            }
            real_card(scenario, P0, "Blaze", Zone::Hand)
        });
        assert_eq!(offered(&runner, blaze), expected, "Mana Flare of {flare:?}");
    }
}

/// High Tide ("Until end of turn, whenever a player taps an Island for mana, that player adds an
/// additional {U}.") costs three mana itself. After it two Islands make four mana, two Plains two.
#[test]
fn chalice_of_the_void_after_high_tide_counts_only_islands() {
    for (color, expected) in [(ManaColor::Blue, true), (ManaColor::White, false)] {
        let (mut runner, (tide, chalice)) = board(Untapped, 2, color, |scenario| {
            for _ in 0..3 {
                scenario.add_basic_land(P0, ManaColor::Blue);
            }
            (
                real_card(scenario, P0, "High Tide", Zone::Hand),
                real_card(scenario, P0, "Chalice of the Void", Zone::Hand),
            )
        });
        // The three Islands added last pay for High Tide.
        let mut lands: Vec<_> = runner
            .state()
            .objects
            .values()
            .filter(|o| o.card_types.core_types.contains(&CoreType::Land))
            .map(|o| o.id)
            .collect();
        lands.sort_unstable();
        let kept = [lands[0], lands[1]];
        set_tapped(&mut runner, kept, true);
        cast(&mut runner, tide);
        runner.advance_until_stack_empty();
        assert_eq!(untapped_lands(&runner), 0);
        set_tapped(&mut runner, kept, false);
        assert_eq!(offered(&runner, chalice), expected, "{color:?}");
    }
}

/// Two Mox Opals ("Activate only if you control three or more artifacts.") stay on the battlefield
/// with Mirror Gallery ("The \"legend rule\" doesn't apply."), which is their third artifact.
#[test]
fn chalice_of_the_void_counts_two_mox_opals_beside_mirror_gallery() {
    assert_offers(
        ManaColor::White,
        |scenario| {
            for name in ["Mirror Gallery", "Mox Opal", "Mox Opal"] {
                real_card(scenario, P0, name, Zone::Battlefield);
            }
            real_card(scenario, P0, "Chalice of the Void", Zone::Hand)
        },
        &[(Untapped, 0, false), (Untapped, 1, true), (Absent, 0, true)],
    );
}

fn set_tapped(runner: &mut GameRunner, permanents: [ObjectId; 2], tapped: bool) {
    for id in permanents {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
    }
}

/// Two Plains and Chalice of the Void of P0's under P1's untapped Trinisphere, in P0's main phase,
/// after a turn of P1's in which Barbflare Gremlin attacked P0, unblocked, or stayed home.
fn after_barbflare_gremlins_turn(attacks: bool) -> (GameRunner, ObjectId, ObjectId) {
    let (mut runner, (gremlin, chalice)) = board(Untapped, 2, ManaColor::White, |scenario| {
        scenario.with_library_top(P0, &["Plains", "Plains"]);
        (
            real_card(scenario, P1, "Barbflare Gremlin", Zone::Battlefield),
            real_card(scenario, P0, "Chalice of the Void", Zone::Hand),
        )
    });
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    let life = state.players[0].life;

    let mut asked_to_attack = false;
    while runner.state().active_player == P1 || runner.state().phase != Phase::PreCombatMain {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { player, .. } => {
                assert_eq!(*player, P1);
                asked_to_attack = true;
                GameAction::DeclareAttackers {
                    attacks: attacks
                        .then_some((gremlin, AttackTarget::Player(P0)))
                        .into_iter()
                        .collect(),
                    bands: vec![],
                }
            }
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected question {other:?}"),
        };
        runner.act(action).expect("the turn goes on");
    }
    assert!(asked_to_attack);
    assert_eq!(runner.state().players[0].life < life, attacks);
    assert_eq!(runner.state().objects[&gremlin].tapped, attacks);
    (runner, gremlin, chalice)
}

/// Barbflare Gremlin ("Whenever a player taps a land for mana, if this creature is tapped, that
/// player adds one mana of any type that land produced.") adds mana for P0 when it attacked in
/// P1's turn just before and is still tapped, and none when it stayed untapped.
#[test]
fn chalice_of_the_void_is_cast_after_barbflare_gremlin_attacked() {
    let (runner, _, chalice) = after_barbflare_gremlins_turn(false);
    assert!(!offered(&runner, chalice));

    let (mut runner, gremlin, chalice) = after_barbflare_gremlins_turn(true);
    assert!(offered(&runner, chalice));
    cast(&mut runner, chalice);
    complete_for_zero(&mut runner, chalice);
    assert_eq!(untapped_lands(&runner), 0);
    assert!(runner.state().objects[&gremlin].tapped);
}

/// With Inga and Esika ("Creatures you control have vigilance and '{T}: Add one mana of any color.
/// Spend this mana only to cast a creature spell.'"), P0 can tap Barbflare Gremlin during the
/// payment (CR 605.3a). That mana can't pay for an artifact, but then each land makes two.
#[test]
fn chalice_of_the_void_is_cast_by_tapping_barbflare_gremlin_during_payment() {
    let (mut runner, (gremlin, chalice)) = board(Untapped, 2, ManaColor::White, |scenario| {
        real_card(scenario, P0, "Inga and Esika", Zone::Battlefield);
        (
            real_card(scenario, P0, "Barbflare Gremlin", Zone::Battlefield),
            real_card(scenario, P0, "Chalice of the Void", Zone::Hand),
        )
    });
    assert!(offered(&runner, chalice));
    cast(&mut runner, chalice);
    announce_x(&mut runner, 0, 0);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    let tap_gremlin = legal_actions(runner.state())
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == gremlin)
        })
        .expect("Barbflare Gremlin can be tapped for mana");
    runner.act(tap_gremlin).expect("the mana ability resolves");
    while let WaitingFor::ChooseManaColor { .. } = runner.state().waiting_for {
        let color = legal_actions(runner.state()).remove(0);
        runner.act(color).expect("a color can be chosen");
    }
    assert!(runner.state().objects[&gremlin].tapped);
    runner
        .act(GameAction::PassPriority)
        .expect("the lands pay the rest");
    assert_eq!(runner.state().objects[&chalice].zone, Zone::Stack);
}

/// Mana Reflection ("If you tap a permanent for mana, it produces twice as much of that mana
/// instead.") doesn't apply to Blood Pet's sacrifice, nor does Badgermole Cub's trigger, because
/// neither taps it for mana (CR 106.12). It applies to a land's {T}.
#[test]
fn chalice_of_the_void_counts_tapping_effects_only_for_tapped_permanents() {
    for card in ["Mana Reflection", "Badgermole Cub"] {
        for (pets, expected) in [(2, false), (3, true)] {
            let (runner, chalice) = board(Untapped, 0, ManaColor::Black, |scenario| {
                real_card(scenario, P0, card, Zone::Battlefield);
                for _ in 0..pets {
                    real_card(scenario, P0, "Blood Pet", Zone::Battlefield);
                }
                real_card(scenario, P0, "Chalice of the Void", Zone::Hand)
            });
            assert_eq!(
                offered(&runner, chalice),
                expected,
                "{card}, {pets} Blood Pets"
            );
        }
    }

    let (mut runner, chalice) = board(Untapped, 2, ManaColor::White, |scenario| {
        real_card(scenario, P0, "Mana Reflection", Zone::Battlefield);
        real_card(scenario, P0, "Chalice of the Void", Zone::Hand)
    });
    cast(&mut runner, chalice);
    complete_for_zero(&mut runner, chalice);
    assert_eq!(untapped_lands(&runner), 0);
}

/// P0 with Chalice of the Void in hand facing P1's untapped Trinisphere, with `sources` on the
/// battlefield, in a Planechase game whose planar deck is the printed `plane`.
fn planechase_board(plane: &str, sources: &[(PlayerId, &str)]) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for &(player, source) in sources {
        real_card(&mut scenario, player, source, Zone::Battlefield);
    }
    real_card(&mut scenario, P1, "Trinisphere", Zone::Battlefield);
    let chalice = real_card(&mut scenario, P0, "Chalice of the Void", Zone::Hand);
    let mut runner = scenario.build();
    load_deck_into_state(
        runner.state_mut(),
        &DeckPayload {
            player: PlayerDeckPayload {
                planar_deck: vec![DeckEntry {
                    card: db.get_face_by_name(plane).expect("a printed plane").clone(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        },
    );
    reveal_starting_plane(runner.state_mut());
    rehydrate_game_from_card_db(runner.state_mut(), db);
    let active = active_plane(runner.state()).expect("the plane is face up");
    assert_eq!(runner.state().objects[&active].name, plane);
    (runner, chalice)
}

/// CR 605.1b: a plane's trigger adds to the payment only if it's a mana ability that this
/// payment sets off. Tember City ("Whenever a player taps a land for mana, Tember City deals 1
/// damage to that player.") and Forbidden Peach Orchard ("Whenever you tap a nonbasic land for
/// mana, each opponent creates a Food token.") add no mana. The Fertile Lands of Saulvinia sees
/// only lands, Event Horizon only {C}, and Eloren Wilds and Jace's Zendikar ("Whenever a player
/// taps a permanent for mana, [...]") see everything. Desert is a nonbasic land with "{T}: Add {C}."
#[test]
fn chalice_of_the_void_is_cast_with_the_mana_a_plane_adds() {
    for (plane, two_plains, two_deserts, sol_ring) in [
        ("Tember City", false, false, false),
        ("Forbidden Peach Orchard", false, false, false),
        ("The Fertile Lands of Saulvinia", true, true, false),
        ("Event Horizon", false, true, true),
        ("Eloren Wilds", true, true, true),
        ("Jace's Zendikar", true, true, true),
    ] {
        for (sources, expected) in [
            (&[(P0, "Plains"), (P0, "Plains")][..], two_plains),
            (&[(P0, "Desert"), (P0, "Desert")][..], two_deserts),
            (&[(P0, "Sol Ring")][..], sol_ring),
        ] {
            let (mut runner, chalice) = planechase_board(plane, sources);
            assert_eq!(offered(&runner, chalice), expected, "{plane}, {sources:?}");
            if expected {
                cast(&mut runner, chalice);
                complete_for_zero(&mut runner, chalice);
                runner.advance_until_stack_empty();
                assert_eq!(
                    runner.state().objects[&chalice].zone,
                    Zone::Battlefield,
                    "{plane}, {sources:?}"
                );
            }
        }
    }
}

/// Creeping Peeper's {U} can only pay for an enchantment spell, unlocking a door or turning a
/// permanent face up, so the planner leaves it untapped and falls short. The {U} that Eloren Wilds
/// adds when P0 taps it by hand has no such restriction, and with the Plains it pays for Chalice.
#[test]
fn chalice_of_the_void_is_cast_with_a_planes_mana_the_planner_misses() {
    let sources = [(P0, "Plains"), (P0, "Creeping Peeper")];
    let (runner, chalice) = planechase_board("Tember City", &sources);
    assert!(!offered(&runner, chalice));

    let (mut runner, chalice) = planechase_board("Eloren Wilds", &sources);
    assert!(offered(&runner, chalice));
    cast(&mut runner, chalice);
    announce_x(&mut runner, 0, 0);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    let tap_peeper = legal_actions(runner.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::ActivateAbility { .. }))
        .expect("Creeping Peeper can be tapped for mana");
    runner.act(tap_peeper).expect("the mana ability resolves");
    runner
        .act(GameAction::PassPriority)
        .expect("the Plains pays the rest");
    assert_eq!(runner.state().objects[&chalice].zone, Zone::Stack);
    assert_eq!(untapped_lands(&runner), 0);
}

/// Kinnan, Bonder Prodigy ("Whenever you tap a nonland permanent for mana, add one mana of any
/// type that permanent produced.") adds mana on the battlefield, but not as a commander that is
/// still in the command zone (CR 113.6).
#[test]
fn chalice_of_the_void_is_cast_with_the_mana_kinnan_adds_from_the_battlefield_only() {
    for (zone, expected) in [(Zone::Command, false), (Zone::Battlefield, true)] {
        let (mut runner, chalice) = board(Untapped, 0, ManaColor::White, |scenario| {
            let kinnan = real_card(scenario, P0, "Kinnan, Bonder Prodigy", Zone::Battlefield);
            if zone == Zone::Command {
                scenario.with_commander(kinnan);
            }
            real_card(scenario, P0, "Sol Ring", Zone::Battlefield);
            real_card(scenario, P0, "Chalice of the Void", Zone::Hand)
        });
        assert_eq!(offered(&runner, chalice), expected, "Kinnan in {zone:?}");
        if expected {
            cast(&mut runner, chalice);
            complete_for_zero(&mut runner, chalice);
        }
    }
}

/// A land tapped for mana on Eloren Wilds can't be taken back, by either player: taking it back
/// returns the land's own mana only, so one land would make any amount.
#[test]
fn a_land_tap_that_a_plane_added_mana_to_is_not_taken_back() {
    let (mut runner, _) = planechase_board("Eloren Wilds", &[(P0, "Plains"), (P1, "Plains")]);
    for player in [P0, P1] {
        let taps = activatable_mana_actions_for_player(runner.state(), player);
        let [GameAction::TapLandForMana { selection, .. }] = &taps[..] else {
            panic!("one land to tap, got {taps:?}");
        };
        let land = selection.source.object_id;
        runner.act(taps[0].clone()).expect("the land can be tapped");
        assert!(runner
            .act(GameAction::UntapLandForMana { object_id: land })
            .is_err());
        assert!(runner.state().objects[&land].tapped);
        assert_eq!(
            runner.state().players[usize::from(player.0)]
                .mana_pool
                .total(),
            2
        );
        runner.act(GameAction::PassPriority).expect("priority");
    }
}

/// The same for Birds of Paradise, whose tap asks for a color before it makes mana. On Event
/// Horizon, which adds only to {C}, its colored tap can be taken back.
#[test]
fn a_colored_tap_that_a_plane_added_mana_to_is_not_taken_back() {
    for (plane, mana) in [("Eloren Wilds", 2), ("Event Horizon", 1)] {
        let (mut runner, _) = planechase_board(plane, &[(P0, "Birds of Paradise")]);
        let selection = activatable_mana_source_selections(runner.state(), P0).remove(0);
        let birds = selection.source.object_id;
        runner
            .act(GameAction::ActivateManaSource { selection })
            .expect("Birds of Paradise can be tapped");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ));
        let color = legal_actions(runner.state()).remove(0);
        runner.act(color).expect("a color can be chosen");
        assert_eq!(runner.state().players[0].mana_pool.total(), mana);
        let taken_back = runner
            .act(GameAction::UntapLandForMana { object_id: birds })
            .is_ok();
        assert_eq!(taken_back, mana == 1, "{plane}");
        assert_eq!(runner.state().objects[&birds].tapped, !taken_back);
        let left = if taken_back { 0 } else { mana };
        assert_eq!(runner.state().players[0].mana_pool.total(), left);
    }
}
