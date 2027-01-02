//! phase-rs/phase#6760: "a[n] X card and/or a[n] Y card from among them" is one
//! optional pick per description, not one card matching either.
//!
//! CR 608.2d: the kept cards are a choice made while the effect resolves.
//! CR 205.2b: a card with several types satisfies any of them, so it can fill
//! either slot, but only one.

use std::collections::HashSet;

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{ChooseFromZoneConstraint, DigRestOrder};
use engine::types::actions::GameAction;
use engine::types::game_state::{CombatDamageAssignmentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const OJER: &str = "Trample\nWhenever Ojer Kaslem deals combat damage to a player, reveal that many cards from the top of your library. You may put a creature card and/or a land card from among them onto the battlefield. Put the rest on the bottom in a random order.\nWhen Ojer Kaslem dies, return it to the battlefield tapped and transformed under its owner's control.";
const HARPER: &str = "Flying\nWhenever this creature attacks, look at the top four cards of your library. You may reveal a Cleric card, a Rogue card, a Warrior card, and/or a Wizard card from among them and put those cards into your hand. Put the rest on the bottom of your library in a random order.";
const KAALIA: &str = "Flying, vigilance\nWhen Kaalia enters, look at the top six cards of your library. You may reveal an Angel card, a Demon card, and/or a Dragon card from among them and put them into your hand. Put the rest on the bottom of your library in a random order.";
const ORB: &str = "{2}, {T}, Sacrifice this artifact: Search your library for up to two basic land cards and/or Gate cards, reveal those cards, put one onto the battlefield tapped and the other into your hand, then shuffle.";

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn id_set(ids: &[ObjectId]) -> HashSet<ObjectId> {
    ids.iter().copied().collect()
}

fn creature(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario
        .add_creature_to_library_top(player, name, 1, 1)
        .id()
}

fn land(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_land_to_library_top(P0, name).id()
}

fn dryad_arbor(scenario: &mut GameScenario) -> ObjectId {
    let mut card = scenario.add_creature_to_library_top(P0, "Dryad Arbor", 1, 1);
    card.as_land()
        .as_creature()
        .with_subtypes(vec!["Forest", "Dryad"]);
    card.id()
}

fn typed_creature(scenario: &mut GameScenario, name: &str, subtypes: Vec<&str>) -> ObjectId {
    let mut card = scenario.add_creature_to_library_top(P0, name, 1, 1);
    card.with_subtypes(subtypes);
    card.id()
}

fn add_ojer(scenario: &mut GameScenario) -> ObjectId {
    let mut ojer = scenario.add_creature(P0, "Ojer Kaslem, Deepest Growth", 6, 5);
    ojer.from_oracle_text_with_keywords(&["Trample"], OJER);
    ojer.id()
}

fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Attack P1 and drive combat until the attack or damage trigger reaches its
/// `DigChoice`. A blocker takes 2 of the attacker's damage, the rest tramples.
fn attack_to_dig_prompt(runner: &mut GameRunner, attacker: ObjectId, blocker: Option<ObjectId>) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare the attack");
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { .. } => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                let blocks: Vec<_> = blocker.map(|id| (id, attacker)).into_iter().collect();
                runner.declare_blockers(&blocks).expect("declare blockers");
            }
            WaitingFor::AssignCombatDamage { .. } => {
                let blocker = blocker.expect("only a blocked attacker assigns damage");
                runner
                    .act(GameAction::AssignCombatDamage {
                        mode: CombatDamageAssignmentMode::Normal,
                        assignments: vec![(blocker, 2)],
                        trample_damage: 4,
                        controller_damage: 0,
                    })
                    .expect("assign trample damage");
            }
            other => panic!("unexpected prompt: {}", other.variant_name()),
        }
    }
    panic!("no DigChoice was reached");
}

struct DigPrompt {
    cards: Vec<ObjectId>,
    keep_count: usize,
    selectable: Vec<ObjectId>,
    slots: usize,
    rest_order: DigRestOrder,
}

fn dig_prompt(runner: &GameRunner) -> DigPrompt {
    let WaitingFor::DigChoice {
        player,
        cards,
        keep_count,
        up_to,
        selectable_cards,
        constraint,
        rest_order,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected DigChoice, got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    assert_eq!(*player, P0);
    assert!(*up_to, "every pick is optional");
    let Some(ChooseFromZoneConstraint::MatchEachFilter { filters }) = constraint else {
        panic!("expected one slot per description, got {constraint:?}");
    };
    DigPrompt {
        cards: cards.clone(),
        keep_count: *keep_count,
        selectable: selectable_cards.clone(),
        slots: filters.len(),
        rest_order: *rest_order,
    }
}

fn assert_back_to_priority(runner: &GameRunner) {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
}

fn pick(runner: &mut GameRunner, cards: &[ObjectId]) {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .expect("a legal pick");
    assert_back_to_priority(runner);
}

/// A refused pick leaves the prompt and the library as they were.
fn assert_refused(runner: &mut GameRunner, cards: &[ObjectId]) {
    let prompt = runner.state().waiting_for.clone();
    let before = library(runner, P0);
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: cards.to_vec(),
            })
            .is_err(),
        "{cards:?} must be refused"
    );
    assert_eq!(runner.state().waiting_for, prompt);
    assert_eq!(library(runner, P0), before);
}

/// Ojer unblocked with exactly `stack`'s cards as P0's library.
fn ojer_prompt_over<const N: usize>(
    stack: impl FnOnce(&mut GameScenario) -> [ObjectId; N],
) -> (GameRunner, [ObjectId; N]) {
    let mut scenario = three_players();
    let ojer = add_ojer(&mut scenario);
    let cards = stack(&mut scenario);
    let mut runner = scenario.build();
    attack_to_dig_prompt(&mut runner, ojer, None);
    (runner, cards)
}

struct Trampled {
    runner: GameRunner,
    under: [ObjectId; 2],
    creature: ObjectId,
    land: ObjectId,
    creature2: ObjectId,
    filler: ObjectId,
    p2_top: ObjectId,
}

/// A blocked Ojer deals 4 to P1, so the top four of six library cards are shown.
fn trampled_prompt() -> Trampled {
    let mut scenario = three_players();
    let ojer = add_ojer(&mut scenario);
    let wall = scenario.add_creature(P1, "Wall", 2, 2).id();
    let under_bottom = scenario.add_card_to_library_top(P0, "Under Bottom");
    let under_top = scenario.add_card_to_library_top(P0, "Under Top");
    let filler = scenario.add_card_to_library_top(P0, "Filler");
    let creature2 = creature(&mut scenario, P0, "Second Creature");
    let land = land(&mut scenario, "Library Land");
    let creature = creature(&mut scenario, P0, "First Creature");
    let p2_top = self::creature(&mut scenario, P2, "Bystander");
    let mut runner = scenario.build();
    attack_to_dig_prompt(&mut runner, ojer, Some(wall));
    Trampled {
        runner,
        under: [under_top, under_bottom],
        creature,
        land,
        creature2,
        filler,
        p2_top,
    }
}

#[test]
fn ojer_puts_a_creature_and_a_land_and_randomizes_the_rest() {
    let mut t = trampled_prompt();
    let prompt = dig_prompt(&t.runner);
    assert_eq!(prompt.cards.len(), 4, "four damage reached the player");
    assert_eq!(prompt.keep_count, 2);
    assert_eq!(prompt.slots, 2);
    assert_eq!(prompt.rest_order, DigRestOrder::Random);
    assert_eq!(
        id_set(&prompt.selectable),
        id_set(&[t.creature, t.land, t.creature2])
    );

    pick(&mut t.runner, &[t.creature, t.land]);
    for id in [t.creature, t.land] {
        let object = &t.runner.state().objects[&id];
        assert_eq!(object.zone, Zone::Battlefield);
        assert_eq!(object.controller, P0);
    }
    let after = library(&t.runner, P0);
    assert_eq!(after[..2], t.under, "untouched cards stay on top");
    assert_eq!(id_set(&after[2..]), id_set(&[t.creature2, t.filler]));
    assert_eq!(library(&t.runner, P2), vec![t.p2_top]);
}

#[test]
fn a_one_card_library_offers_one_pick() {
    let (mut runner, [only]) = ojer_prompt_over(|s| [creature(s, P0, "Only Creature")]);
    let prompt = dig_prompt(&runner);
    assert_eq!(prompt.cards, vec![only]);
    assert_eq!(prompt.keep_count, 1);
    pick(&mut runner, &[only]);
    assert_eq!(zone_of(&runner, only), Zone::Battlefield);
}

#[test]
fn two_cards_of_one_slot_are_refused() {
    let (mut runner, [c1, c2, l1, l2]) = ojer_prompt_over(|s| {
        [
            creature(s, P0, "Creature A"),
            creature(s, P0, "Creature B"),
            land(s, "Land A"),
            land(s, "Land B"),
        ]
    });
    assert_eq!(dig_prompt(&runner).keep_count, 2);
    assert_refused(&mut runner, &[c1, c2]);
    assert_refused(&mut runner, &[l1, l2]);
    pick(&mut runner, &[c1, l1]);
    assert_eq!(zone_of(&runner, c1), Zone::Battlefield);
    assert_eq!(zone_of(&runner, l1), Zone::Battlefield);
    assert_eq!(zone_of(&runner, c2), Zone::Library);
    assert_eq!(zone_of(&runner, l2), Zone::Library);
}

/// Dryad Arbor is a creature land, so it fills whichever slot the other card
/// leaves open, in either submission order.
#[test]
fn dryad_arbor_fills_either_slot() {
    for partner_is_land in [true, false] {
        for arbor_first in [true, false] {
            let (mut runner, [arbor, partner]) = ojer_prompt_over(|s| {
                let arbor = dryad_arbor(s);
                let partner = if partner_is_land {
                    land(s, "Forest")
                } else {
                    creature(s, P0, "Creature")
                };
                [arbor, partner]
            });
            assert_eq!(dig_prompt(&runner).keep_count, 2);
            if arbor_first {
                pick(&mut runner, &[arbor, partner]);
            } else {
                pick(&mut runner, &[partner, arbor]);
            }
            assert_eq!(zone_of(&runner, arbor), Zone::Battlefield);
            assert_eq!(zone_of(&runner, partner), Zone::Battlefield);
        }
    }
}

#[test]
fn two_dryad_arbors_fill_both_slots_but_three_cards_do_not_fit() {
    let (mut runner, [a, b, c, l]) = ojer_prompt_over(|s| {
        [
            dryad_arbor(s),
            dryad_arbor(s),
            creature(s, P0, "Creature"),
            land(s, "Forest"),
        ]
    });
    assert_refused(&mut runner, &[a, c, l]);
    pick(&mut runner, &[a, b]);
    assert_eq!(zone_of(&runner, a), Zone::Battlefield);
    assert_eq!(zone_of(&runner, b), Zone::Battlefield);
}

#[test]
fn the_pick_may_be_declined_or_fill_only_one_slot() {
    for take_land in [false, true] {
        let (mut runner, [c, l]) =
            ojer_prompt_over(|s| [creature(s, P0, "Creature"), land(s, "Forest")]);
        dig_prompt(&runner);
        let chosen = if take_land { vec![l] } else { vec![] };
        pick(&mut runner, &chosen);
        assert_eq!(zone_of(&runner, c), Zone::Library);
        let expected = if take_land {
            Zone::Battlefield
        } else {
            Zone::Library
        };
        assert_eq!(zone_of(&runner, l), expected);
    }
}

#[test]
fn harper_recruiter_takes_one_of_each_of_four_types() {
    let mut scenario = three_players();
    let harper = {
        let mut card = scenario.add_creature(P0, "Harper Recruiter", 3, 1);
        card.from_oracle_text_with_keywords(&["Flying"], HARPER);
        card.id()
    };
    let picks: Vec<ObjectId> = ["Cleric", "Rogue", "Warrior", "Wizard"]
        .into_iter()
        .map(|subtype| typed_creature(&mut scenario, subtype, vec![subtype]))
        .collect();
    let mut runner = scenario.build();
    attack_to_dig_prompt(&mut runner, harper, None);
    let prompt = dig_prompt(&runner);
    assert_eq!(prompt.keep_count, 4);
    assert_eq!(prompt.slots, 4);
    pick(&mut runner, &picks);
    for id in picks {
        assert_eq!(zone_of(&runner, id), Zone::Hand);
    }
}

/// Kaalia cast and resolved to her reveal prompt over `subtype_lists`.
fn kaalia_prompt(subtype_lists: &[&[&str]]) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = three_players();
    let kaalia = scenario
        .add_creature_to_hand_from_oracle(P0, "Kaalia, Zenith Seeker", 3, 3, KAALIA)
        .id();
    let cards = subtype_lists
        .iter()
        .map(|subtypes| typed_creature(&mut scenario, "Listed", subtypes.to_vec()))
        .collect();
    let mut runner = scenario.build();
    runner.cast(kaalia).resolve();
    (runner, cards)
}

#[test]
fn a_card_with_two_listed_types_counts_as_one_of_them() {
    let (mut runner, cards) = kaalia_prompt(&[&["Angel", "Demon"], &["Angel"], &["Angel"]]);
    let [both, angel, angel2] = cards[..] else {
        panic!("three cards");
    };
    assert_eq!(dig_prompt(&runner).keep_count, 3);
    assert_refused(&mut runner, &[angel, angel2]);
    pick(&mut runner, &[both, angel]);
    assert_eq!(zone_of(&runner, both), Zone::Hand);
    assert_eq!(zone_of(&runner, angel), Zone::Hand);
}

#[test]
fn a_fourth_card_has_no_slot() {
    let (mut runner, cards) = kaalia_prompt(&[&["Angel"], &["Demon"], &["Dragon"], &["Dragon"]]);
    assert_eq!(dig_prompt(&runner).keep_count, 3);
    assert_refused(&mut runner, &cards);
    pick(&mut runner, &cards[..3]);
}

#[test]
fn ai_candidates_offer_the_pair_and_only_legal_sets() {
    let t = trampled_prompt();
    let picks: Vec<Vec<ObjectId>> = legal_actions(t.runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::SelectCards { cards } => Some(cards),
            _ => None,
        })
        .collect();
    assert!(picks.iter().any(Vec::is_empty));
    assert!(picks
        .iter()
        .any(|set| id_set(set) == id_set(&[t.creature, t.land])));
    assert!(!picks
        .iter()
        .any(|set| set.contains(&t.creature) && set.contains(&t.creature2)));
    for set in picks {
        let mut runner = GameRunner::from_state(t.runner.state().clone());
        runner
            .act(GameAction::SelectCards { cards: set })
            .expect("every candidate is legal");
    }
}

/// A counted "and/or" union is one group, not slots.
#[test]
fn navigation_orb_still_finds_two_basic_lands() {
    let mut scenario = three_players();
    let orb = {
        let mut card = scenario.add_creature(P0, "Navigation Orb", 0, 0);
        card.as_artifact().from_oracle_text(ORB);
        card.id()
    };
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 2],
    );
    let basics: Vec<ObjectId> = ["Forest", "Plains"]
        .into_iter()
        .map(|name| {
            let mut card = scenario.add_land_to_library_top(P0, name);
            card.as_basic().with_subtypes(vec![name]);
            card.id()
        })
        .collect();
    let mut runner = scenario.build();
    runner.activate(orb, 0).resolve();
    let WaitingFor::SearchChoice { player: P0, .. } = runner.state().waiting_for else {
        panic!("got {}", runner.state().waiting_for.variant_name());
    };
    runner
        .act(GameAction::SelectCards {
            cards: basics.clone(),
        })
        .expect("two basics are a legal find");
    let WaitingFor::SearchPartitionChoice { player: P0, .. } = runner.state().waiting_for else {
        panic!("got {}", runner.state().waiting_for.variant_name());
    };
    pick(&mut runner, &basics[..1]);
    assert_eq!(zone_of(&runner, basics[0]), Zone::Battlefield);
    assert_eq!(zone_of(&runner, basics[1]), Zone::Hand);
}

/// SHAPE: the effect chains of the neighbouring forms. Eivor and Sludge Titan
/// (mill form) offer one pick per description, and the next four search for one
/// card per description. The last four are unions (one card or a printed count)
/// and an "and" list.
#[test]
fn neighbouring_forms_keep_their_reading() {
    let parsed = parse(
        "Eivor, Wolf-Kissed",
        "Trample, haste\nWhenever Eivor deals combat damage to a player, you mill that many cards. You may put a Saga card and/or a land card from among them onto the battlefield.",
        &["Haste", "Trample"],
        &["Creature"],
        &["Human", "Assassin", "Warrior"],
    );
    assert_pin(&parsed.triggers[0].execute, PIN_EIVOR__WOLF_KISSED);
    let parsed = parse(
        "Sludge Titan",
        "Trample\nWhenever this creature enters or attacks, mill five cards. You may put a creature card and/or a land card from among them into your hand.",
        &["Trample"],
        &["Creature"],
        &["Zombie", "Giant"],
    );
    assert_pin(&parsed.triggers[0].execute, PIN_SLUDGE_TITAN);
    let parsed = parse(
        "Agency Outfitter",
        "Flying\nWhen this creature enters, you may search your graveyard, hand and/or library for a card named Magnifying Glass and/or a card named Thinking Cap and put them onto the battlefield. If you search your library this way, shuffle.",
        &["Flying"],
        &["Creature"],
        &["Sphinx", "Detective"],
    );
    assert_pin(&parsed.triggers[0].execute, PIN_AGENCY_OUTFITTER);
    let parsed = parse(
        "Alpine Houndmaster",
        "When this creature enters, you may search your library for a card named Alpine Watchdog and/or a card named Igneous Cur, reveal them, put them into your hand, then shuffle.\nWhenever this creature attacks, it gets +X/+0 until end of turn, where X is the number of other attacking creatures.",
        &[],
        &["Creature"],
        &["Human", "Warrior"],
    );
    assert_pin(&parsed.triggers[0].execute, PIN_ALPINE_HOUNDMASTER);
    let parsed = parse(
        "Axgard Armory",
        "This land enters tapped.\n{T}: Add {W}.\n{1}{R}{R}{W}, {T}, Sacrifice this land: Search your library for an Aura card and/or an Equipment card, reveal them, put them into your hand, then shuffle.",
        &[],
        &["Land"],
        &[],
    );
    assert_pin(&parsed.abilities[1], PIN_AXGARD_ARMORY);
    let parsed = parse(
        "Invent",
        "Search your library for an instant card and/or a sorcery card, reveal them, put them into your hand, then shuffle.",
        &[],
        &["Instant"],
        &[],
    );
    assert_pin(&parsed.abilities[0], PIN_INVENT);
    let parsed = parse(
        "Navigation Orb",
        "{2}, {T}, Sacrifice this artifact: Search your library for up to two basic land cards and/or Gate cards, reveal those cards, put one onto the battlefield tapped and the other into your hand, then shuffle.",
        &[],
        &["Artifact"],
        &[],
    );
    assert_pin(&parsed.abilities[0], PIN_NAVIGATION_ORB);
    let parsed = parse(
        "Follow the Lumarets",
        "Infusion — Look at the top four cards of your library. You may reveal a creature or land card from among them and put it into your hand. If you gained life this turn, you may instead reveal two creature and/or land cards from among them and put them into your hand. Put the rest on the bottom of your library in a random order.",
        &[],
        &["Sorcery"],
        &[],
    );
    assert_pin(&parsed.abilities[0], PIN_FOLLOW_THE_LUMARETS);
    let parsed = parse(
        "Search for Glory",
        "Search your library for a snow permanent card, a legendary card, or a Saga card, reveal it, put it into your hand, then shuffle. You gain 1 life for each {S} spent to cast this spell. ({S} is mana from a snow source.)",
        &[],
        &["Sorcery"],
        &[],
    );
    assert_pin(&parsed.abilities[0], PIN_SEARCH_FOR_GLORY);
    let parsed = parse(
        "Krosan Verge",
        "This land enters tapped.\n{T}: Add {C}.\n{2}, {T}, Sacrifice this land: Search your library for a Forest card and a Plains card, put them onto the battlefield tapped, then shuffle.",
        &[],
        &["Land"],
        &[],
    );
    assert_pin(&parsed.abilities[1], PIN_KROSAN_VERGE);
}

fn parse(
    name: &str,
    text: &str,
    keywords: &[&str],
    types: &[&str],
    subtypes: &[&str],
) -> engine::parser::oracle::ParsedAbilities {
    let owned = |list: &[&str]| -> Vec<String> { list.iter().map(|s| s.to_string()).collect() };
    parse_oracle_text(
        text,
        name,
        &owned(keywords),
        &owned(types),
        &owned(subtypes),
    )
}

fn assert_pin(actual: &impl serde::Serialize, expected: &str) {
    assert_eq!(
        serde_json::to_value(actual).expect("serializable"),
        serde_json::from_str::<serde_json::Value>(expected).expect("valid pin"),
    );
}

const PIN_EIVOR__WOLF_KISSED: &str = r#"{"kind":"Spell","effect":{"type":"Mill","count":{"type":"Ref","qty":{"type":"EventContextAmount"}},"target":{"type":"Controller"},"destination":"Graveyard"},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChooseFromZone","count":2,"zone":"Graveyard","zone_owner":"Controller","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":[{"Subtype":"Saga"}],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land"],"controller":null,"properties":[]}]},"chooser":"Controller","candidate_source":"Tracked","up_to":true,"constraint":{"type":"MatchEachFilter","filters":[{"type":"Typed","type_filters":[{"Subtype":"Saga"}],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land"],"controller":null,"properties":[]}]}},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":null,"destination":"Battlefield","target":{"type":"ParentTarget"},"owner_library":false,"enter_transformed":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false}"#;
const PIN_SLUDGE_TITAN: &str = r#"{"kind":"Spell","effect":{"type":"Mill","count":{"type":"Fixed","value":5},"target":{"type":"Controller"},"destination":"Graveyard"},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChooseFromZone","count":2,"zone":"Graveyard","zone_owner":"Controller","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Creature"],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land"],"controller":null,"properties":[]}]},"chooser":"Controller","candidate_source":"Tracked","up_to":true,"constraint":{"type":"MatchEachFilter","filters":[{"type":"Typed","type_filters":["Creature"],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land"],"controller":null,"properties":[]}]}},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":null,"destination":"Hand","target":{"type":"ParentTarget"},"owner_library":false,"enter_transformed":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false}"#;
const PIN_AGENCY_OUTFITTER: &str = r#"{"kind":"Spell","effect":{"type":"SearchLibrary","source_zones":["Graveyard","Hand","Library"],"zone_selection":{"type":"AnyListed"},"filter":{"type":"Or","filters":[{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"magnifying glass"}]},{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"thinking cap"}]}]},"count":{"type":"Fixed","value":2},"reveal":false,"selection_constraint":{"type":"MatchEachFilter","filters":[{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"magnifying glass"}]},{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"thinking cap"}]}]}},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":null,"destination":"Battlefield","target":{"type":"Any"},"owner_library":false,"enter_transformed":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"Shuffle","target":{"type":"Controller"}},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":{"type":"ScopedPlayerMatches","filter":{"type":"PerformedActionThisWay","relation":{"type":"Controller"},"action":"SearchedLibrary"}},"optional_targeting":false,"optional":false,"forward_result":false,"sub_link":"SequentialSibling"},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":true,"forward_result":false}"#;
const PIN_ALPINE_HOUNDMASTER: &str = r#"{"kind":"Spell","effect":{"type":"SearchLibrary","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"alpine watchdog"}]},{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"igneous cur"}]}]},"count":{"type":"Fixed","value":2},"reveal":true,"selection_constraint":{"type":"MatchEachFilter","filters":[{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"alpine watchdog"}]},{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"Named","name":"igneous cur"}]}]}},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":"Library","destination":"Hand","target":{"type":"Any"},"owner_library":false,"enter_transformed":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"Shuffle","target":{"type":"Controller"}},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":true,"forward_result":false}"#;
const PIN_AXGARD_ARMORY: &str = r#"{"kind":"Activated","effect":{"type":"SearchLibrary","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Enchantment",{"Subtype":"Aura"}],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Artifact",{"Subtype":"Equipment"}],"controller":null,"properties":[]}]},"count":{"type":"Fixed","value":2},"reveal":true,"selection_constraint":{"type":"MatchEachFilter","filters":[{"type":"Typed","type_filters":["Enchantment",{"Subtype":"Aura"}],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Artifact",{"Subtype":"Equipment"}],"controller":null,"properties":[]}]}},"cost":{"type":"Composite","costs":[{"type":"Mana","cost":{"type":"Cost","shards":["Red","Red","White"],"generic":1}},{"type":"Tap"},{"type":"Sacrifice","target":{"type":"SelfRef"},"count":1}]},"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":"Library","destination":"Hand","target":{"type":"Any"},"owner_library":false,"enter_transformed":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"Shuffle","target":{"type":"Controller"}},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":"{1}{R}{R}{W}, {T}, Sacrifice ~: Search your library for an Aura card and/or an Equipment card, reveal them, put them into your hand, then shuffle.","target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false}"#;
const PIN_INVENT: &str = r#"{"kind":"Spell","effect":{"type":"SearchLibrary","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Instant"],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Sorcery"],"controller":null,"properties":[]}]},"count":{"type":"Fixed","value":2},"reveal":true,"selection_constraint":{"type":"MatchEachFilter","filters":[{"type":"Typed","type_filters":["Instant"],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Sorcery"],"controller":null,"properties":[]}]}},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":"Library","destination":"Hand","target":{"type":"Any"},"owner_library":false,"enter_transformed":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"Shuffle","target":{"type":"Controller"}},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":"Search your library for an instant card and/or a sorcery card, reveal them, put them into your hand, then shuffle.","target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false}"#;
const PIN_NAVIGATION_ORB: &str = r#"{"kind":"Activated","effect":{"type":"SearchLibrary","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Land"],"controller":null,"properties":[{"type":"HasSupertype","value":"Basic"}]},{"type":"Typed","type_filters":["Land",{"Subtype":"Gate"}],"controller":null,"properties":[]}]},"count":{"type":"UpTo","max":{"type":"Fixed","value":2}},"reveal":true,"split":{"primary_destination":"Battlefield","primary_count":1,"primary_enter_tapped":true,"rest_destination":"Hand"}},"cost":{"type":"Composite","costs":[{"type":"Mana","cost":{"type":"Cost","shards":[],"generic":2}},{"type":"Tap"},{"type":"Sacrifice","target":{"type":"SelfRef"},"count":1}]},"sub_ability":{"kind":"Spell","effect":{"type":"Shuffle","target":{"type":"Controller"}},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":"{2}, {T}, Sacrifice ~: Search your library for up to two basic land cards and/or Gate cards, reveal those cards, put one onto the battlefield tapped and the other into your hand, then shuffle.","target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false}"#;
const PIN_FOLLOW_THE_LUMARETS: &str = r#"{"kind":"Spell","effect":{"type":"Dig","player":{"type":"Controller"},"count":{"type":"Fixed","value":4},"destination":"Hand","keep_count":2,"up_to":false,"filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Creature"],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land"],"controller":null,"properties":[]}]},"rest_destination":"Library","rest_order":"random","reveal":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":null,"else_ability":{"kind":"Spell","effect":{"type":"Dig","player":{"type":"Controller"},"count":{"type":"Fixed","value":4},"destination":"Hand","keep_count":1,"up_to":true,"filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Creature"],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land"],"controller":null,"properties":[]}]},"rest_destination":"Library","rest_order":"random","reveal":true,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":"Infusion \u2014 Look at the top four cards of your library. You may reveal a creature or land card from among them and put it into your hand. If you gained life this turn, you may instead reveal two creature and/or land cards from among them and put them into your hand. Put the rest on the bottom of your library in a random order.","target_prompt":null,"condition":{"type":"QuantityCheck","lhs":{"type":"Ref","qty":{"type":"LifeGained","basis":{"type":"Controller"}}},"comparator":"GE","rhs":{"type":"Fixed","value":1}},"optional_targeting":false,"optional":false,"forward_result":false}"#;
const PIN_SEARCH_FOR_GLORY: &str = r#"{"kind":"Spell","effect":{"type":"SearchLibrary","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Permanent"],"controller":null,"properties":[{"type":"HasSupertype","value":"Snow"}]},{"type":"Typed","type_filters":["Card"],"controller":null,"properties":[{"type":"HasSupertype","value":"Legendary"}]},{"type":"Typed","type_filters":["Enchantment",{"Subtype":"Saga"}],"controller":null,"properties":[]}]},"count":{"type":"Fixed","value":1},"reveal":true},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":"Library","destination":"Hand","target":{"type":"Any"},"owner_library":false,"enter_transformed":false,"enter_tapped":false,"enters_attacking":false},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"Shuffle","target":{"type":"Controller"}},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"GainLife","amount":{"type":"Ref","qty":{"type":"ManaSpentToCast","scope":"SelfObject","metric":{"type":"FromSource","source_filter":{"type":"Typed","type_filters":[],"controller":null,"properties":[{"type":"HasSupertype","value":"Snow"}]}}}}},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false,"sub_link":"SequentialSibling"},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":"Search your library for a snow permanent card, a legendary card, or a Saga card, reveal it, put it into your hand, then shuffle. You gain 1 life for each {S} spent to cast this spell.","target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false}"#;
const PIN_KROSAN_VERGE: &str = r#"{"kind":"Activated","effect":{"type":"SearchLibrary","filter":{"type":"Or","filters":[{"type":"Typed","type_filters":["Land",{"Subtype":"Forest"}],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land",{"Subtype":"Plains"}],"controller":null,"properties":[]}]},"count":{"type":"Fixed","value":2},"reveal":false,"selection_constraint":{"type":"MatchEachFilter","filters":[{"type":"Typed","type_filters":["Land",{"Subtype":"Forest"}],"controller":null,"properties":[]},{"type":"Typed","type_filters":["Land",{"Subtype":"Plains"}],"controller":null,"properties":[]}]}},"cost":{"type":"Composite","costs":[{"type":"Mana","cost":{"type":"Cost","shards":[],"generic":2}},{"type":"Tap"},{"type":"Sacrifice","target":{"type":"SelfRef"},"count":1}]},"sub_ability":{"kind":"Spell","effect":{"type":"ChangeZone","origin":"Library","destination":"Battlefield","target":{"type":"Any"},"owner_library":false,"enter_transformed":false,"enter_tapped":true,"enters_attacking":false},"cost":null,"sub_ability":{"kind":"Spell","effect":{"type":"Shuffle","target":{"type":"Controller"}},"cost":null,"sub_ability":null,"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":null,"target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false},"duration":null,"description":"{2}, {T}, Sacrifice ~: Search your library for a Forest card and a Plains card, put them onto the battlefield tapped, then shuffle.","target_prompt":null,"condition":null,"optional_targeting":false,"optional":false,"forward_result":false}"#;
