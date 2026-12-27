//! phase-rs/phase#12760: a cost change that reads targets takes "a creature" to
//! mean a creature on the battlefield (CR 109.2), not a creature card in another
//! zone (CR 109.2a) or a creature spell (CR 109.2b). Phrases that print "card"
//! or "spell" keep reaching those objects.

use engine::ai_support::legal_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    Comparator, FilterProp, QuantityExpr, TargetFilter, TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCostShard::{Black, Blue, Green, Red};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;

const KILLIAN: &str = "Lifelink\nMenace (This creature can't be blocked except by two or more creatures.)\nSpells you cast that target a creature cost {2} less to cast.";
const KASMINA: &str = "Spells your opponents cast that target a creature or planeswalker you control cost {2} more to cast.\n[\u{2212}2]: Create a 2/2 blue Wizard creature token. Draw a card, then discard a card.";
const KOPALA: &str = "Spells your opponents cast that target a Merfolk you control cost {2} more to cast.\nAbilities your opponents activate that target a Merfolk you control cost {2} more to activate.";
const HOJO: &str = "The first activated ability you activate during your turn that targets a creature you control costs {2} less to activate.\nWhenever one or more creatures you control become the target of an activated ability, draw a card. This ability triggers only once each turn.";
const ESIOR: &str = "Flying\nSpells your opponents cast that target one or more commanders you control cost {3} more to cast.\nPartner (You can have two commanders if both have partner.)";
const BOREAL: &str =
    "Flying\nSpells your opponents cast that target this creature cost {2} more to cast.";

const ZOMBIFY: &str = "Return target creature card from your graveyard to the battlefield.";
const MURDER: &str = "Destroy target creature.";
const LETHAL_PROTECTION: &str = "Destroy target creature. Return up to one target creature card from your graveyard to your hand.";
const ESSENCE_SCATTER: &str = "Counter target creature spell.";
const NO_ONE_LEFT_BEHIND: &str = "This spell costs {3} less to cast if it targets a creature card with mana value 3 or less.\nReturn target creature card from your graveyard to the battlefield.";
const REVOKE_DEMISE: &str = "This spell costs {2} less to cast if it targets a creature card with mana value 3 or less.\nReturn target creature card from your graveyard to the battlefield. You gain 2 life.";
const OUT_OF_AIR: &str =
    "This spell costs {2} less to cast if it targets a creature spell.\nCounter target spell.";
const BRUSH_OFF: &str = "This spell costs {1}{U} less to cast if it targets an instant or sorcery spell.\nCounter target spell.";
const MYSTICAL_DISPUTE: &str = "This spell costs {2} less to cast if it targets a blue spell.\nCounter target spell unless its controller pays {3}.";
const DIVINATION: &str = "Draw two cards.";
const CREMATE: &str = "Exile target card from a graveyard.\nDraw a card.";
const CANCEL: &str = "Counter target spell.";
const OOZE: &str = "{G}: Exile target card from a graveyard. If it was a creature card, put a +1/+1 counter on this creature and you gain 1 life.";
const ICY: &str = "{1}, {T}: Tap target artifact, creature, or land.";
const WRETCH: &str = "{1}: Exile target card from a graveyard.";

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn scenario() -> GameScenario {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    s
}

fn add_mana(s: &mut GameScenario, player: PlayerId, color: ManaType, amount: usize) {
    s.with_mana_pool(
        player,
        (0..amount)
            .map(|_| ManaUnit::new(color, ObjectId(0), false, Vec::new()))
            .collect(),
    );
}

fn spell(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    text: &str,
    mana_cost: ManaCost,
) -> ObjectId {
    s.add_spell_to_hand_from_oracle(player, name, is_instant, text)
        .with_mana_cost(mana_cost)
        .id()
}

fn murder(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    spell(s, player, "Murder", true, MURDER, cost(&[Black, Black], 1))
}

fn cremate(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    spell(s, player, "Cremate", true, CREMATE, cost(&[Black], 0))
}

fn divination(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    spell(s, player, "Divination", false, DIVINATION, cost(&[Blue], 2))
}

fn bears_in_hand(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_to_hand(player, "Grizzly Bears", 2, 2)
        .with_mana_cost(cost(&[Green], 1))
        .id()
}

fn bears_in_graveyard(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_to_graveyard(player, "Grizzly Bears", 2, 2)
        .with_mana_cost(cost(&[Green], 1))
        .id()
}

fn hill_giant(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Hill Giant", 3, 3)
        .with_mana_cost(cost(&[Red], 3))
        .id()
}

fn killian(s: &mut GameScenario) {
    s.add_creature_from_oracle(P0, "Killian, Ink Duelist", 2, 2, KILLIAN);
}

fn pool(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player")
        .mana_pool
        .total()
}

fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..3 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!(
        "{player:?} never got priority: {:?}",
        runner.state().waiting_for
    );
}

/// Casts to the stack and returns the mana the caster spent.
fn cast_spent(
    runner: &mut GameRunner,
    player: PlayerId,
    spell: ObjectId,
    targets: &[ObjectId],
) -> usize {
    let before = pool(runner, player);
    runner.cast(spell).target_objects(targets).commit();
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == spell),
        "the spell must be on the stack"
    );
    before - pool(runner, player)
}

/// Activates the source's first ability, resolves it, and returns the mana spent.
fn activate_spent(
    runner: &mut GameRunner,
    player: PlayerId,
    source: ObjectId,
    target: ObjectId,
) -> usize {
    let before = pool(runner, player);
    runner.activate(source, 0).target_object(target).resolve();
    before - pool(runner, player)
}

fn offered(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

#[test]
fn killian_does_not_discount_a_creature_card_in_a_graveyard() {
    let mut s = scenario();
    killian(&mut s);
    let card = bears_in_graveyard(&mut s, P0);
    let zombify = spell(&mut s, P0, "Zombify", false, ZOMBIFY, cost(&[Black], 3));
    add_mana(&mut s, P0, ManaType::Black, 8);
    let mut runner = s.build();
    assert_eq!(cast_spent(&mut runner, P0, zombify, &[card]), 4);
}

#[test]
fn killian_discounts_a_creature_on_the_battlefield() {
    let mut s = scenario();
    killian(&mut s);
    let giant = hill_giant(&mut s, P1);
    let murder = murder(&mut s, P0);
    add_mana(&mut s, P0, ManaType::Black, 8);
    let mut runner = s.build();
    assert_eq!(cast_spent(&mut runner, P0, murder, &[giant]), 2);
}

#[test]
fn killian_discounts_when_one_of_two_targets_qualifies() {
    let mut s = scenario();
    killian(&mut s);
    let giant = hill_giant(&mut s, P1);
    let card = bears_in_graveyard(&mut s, P0);
    let protection = spell(
        &mut s,
        P0,
        "Lethal Protection",
        false,
        LETHAL_PROTECTION,
        cost(&[Black], 3),
    );
    add_mana(&mut s, P0, ManaType::Black, 8);
    let mut runner = s.build();
    assert_eq!(cast_spent(&mut runner, P0, protection, &[giant, card]), 2);
}

#[test]
fn killian_does_not_discount_a_creature_spell() {
    let mut s = scenario();
    killian(&mut s);
    let bears = bears_in_hand(&mut s, P1);
    let scatter = spell(
        &mut s,
        P0,
        "Essence Scatter",
        true,
        ESSENCE_SCATTER,
        cost(&[Blue], 1),
    );
    add_mana(&mut s, P0, ManaType::Blue, 8);
    add_mana(&mut s, P1, ManaType::Green, 8);
    let mut runner = s.build();
    give_turn(&mut runner, P1);
    cast_spent(&mut runner, P1, bears, &[]);
    pass_to(&mut runner, P0);
    assert_eq!(cast_spent(&mut runner, P0, scatter, &[bears]), 2);
}

#[test]
fn killian_offers_only_casts_the_discount_reaches() {
    let mut s = scenario();
    killian(&mut s);
    hill_giant(&mut s, P1);
    bears_in_graveyard(&mut s, P0);
    let zombify = spell(&mut s, P0, "Zombify", false, ZOMBIFY, cost(&[Black], 3));
    let murder = murder(&mut s, P0);
    let protection = spell(
        &mut s,
        P0,
        "Lethal Protection",
        false,
        LETHAL_PROTECTION,
        cost(&[Black], 3),
    );
    add_mana(&mut s, P0, ManaType::Black, 2);
    let runner = s.build();
    assert!(offered(&runner, murder));
    assert!(offered(&runner, protection));
    assert!(!offered(&runner, zombify));
}

#[test]
fn a_creature_card_discount_still_reaches_the_graveyard() {
    for (name, text, discounted) in [
        ("No One Left Behind", NO_ONE_LEFT_BEHIND, 2),
        ("Revoke Demise", REVOKE_DEMISE, 3),
    ] {
        for (small, expected) in [(true, discounted), (false, 5)] {
            let mut s = scenario();
            let card = if small {
                bears_in_graveyard(&mut s, P0)
            } else {
                s.add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
                    .with_mana_cost(cost(&[Red], 3))
                    .id()
            };
            let reanimate = spell(&mut s, P0, name, false, text, cost(&[Black], 4));
            add_mana(&mut s, P0, ManaType::Black, 8);
            let mut runner = s.build();
            assert_eq!(
                cast_spent(&mut runner, P0, reanimate, &[card]),
                expected,
                "{name}, small target: {small}"
            );
        }
    }

    for small in [true, false] {
        let mut s = scenario();
        if small {
            bears_in_graveyard(&mut s, P0);
        } else {
            s.add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
                .with_mana_cost(cost(&[Red], 3));
        }
        let reanimate = spell(
            &mut s,
            P0,
            "No One Left Behind",
            false,
            NO_ONE_LEFT_BEHIND,
            cost(&[Black], 4),
        );
        add_mana(&mut s, P0, ManaType::Black, 2);
        let runner = s.build();
        assert_eq!(offered(&runner, reanimate), small);
    }
}

/// P1 casts `target` on P1's turn and P0 answers with `counter`; returns what P0
/// spent.
fn counter_spent(name: &str, text: &str, counter_cost: ManaCost, creature: bool) -> usize {
    let mut s = scenario();
    let target = if creature {
        bears_in_hand(&mut s, P1)
    } else {
        divination(&mut s, P1)
    };
    let counter = spell(&mut s, P0, name, true, text, counter_cost);
    add_mana(&mut s, P0, ManaType::Blue, 8);
    add_mana(&mut s, P1, ManaType::Blue, 4);
    add_mana(&mut s, P1, ManaType::Green, 4);
    let mut runner = s.build();
    give_turn(&mut runner, P1);
    cast_spent(&mut runner, P1, target, &[]);
    pass_to(&mut runner, P0);
    cast_spent(&mut runner, P0, counter, &[target])
}

#[test]
fn spell_discounts_still_reach_the_stack() {
    let out_of_air =
        |creature| counter_spent("Out of Air", OUT_OF_AIR, cost(&[Blue, Blue], 2), creature);
    assert_eq!(out_of_air(true), 2);
    assert_eq!(out_of_air(false), 4);

    let brush_off =
        |creature| counter_spent("Brush Off", BRUSH_OFF, cost(&[Blue, Blue], 2), creature);
    assert_eq!(brush_off(false), 2);
    assert_eq!(brush_off(true), 4);

    let dispute = |creature| {
        counter_spent(
            "Mystical Dispute",
            MYSTICAL_DISPUTE,
            cost(&[Blue], 2),
            creature,
        )
    };
    assert_eq!(dispute(false), 1);
    assert_eq!(dispute(true), 3);
}

#[test]
fn opposing_taxes_ignore_a_creature_card_in_a_graveyard() {
    for merfolk in [false, true] {
        let mut s = scenario();
        let (permanent, card) = if merfolk {
            s.add_creature_from_oracle(P0, "Kopala, Warden of Waves", 2, 2, KOPALA)
                .with_subtypes(vec!["Merfolk", "Wizard"]);
            let permanent = s
                .add_creature(P0, "Merfolk of the Pearl Trident", 1, 1)
                .with_subtypes(vec!["Merfolk"])
                .id();
            let card = s
                .add_creature_to_graveyard(P0, "Merfolk of the Pearl Trident", 1, 1)
                .with_subtypes(vec!["Merfolk"])
                .id();
            (permanent, card)
        } else {
            s.add_planeswalker_from_oracle(P0, "Kasmina, Enigmatic Mentor", "Kasmina", 5, KASMINA);
            let permanent = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
            (permanent, bears_in_graveyard(&mut s, P0))
        };
        let cremate = cremate(&mut s, P1);
        let murder = murder(&mut s, P1);
        add_mana(&mut s, P1, ManaType::Black, 8);
        let mut runner = s.build();
        give_turn(&mut runner, P1);
        assert_eq!(
            cast_spent(&mut runner, P1, cremate, &[card]),
            1,
            "merfolk: {merfolk}"
        );
        assert_eq!(
            cast_spent(&mut runner, P1, murder, &[permanent]),
            5,
            "merfolk: {merfolk}"
        );
    }
}

#[test]
fn kasmina_does_not_tax_countering_a_creature_spell() {
    let mut s = scenario();
    s.add_planeswalker_from_oracle(P0, "Kasmina, Enigmatic Mentor", "Kasmina", 5, KASMINA);
    let bears = bears_in_hand(&mut s, P0);
    let cancel = spell(&mut s, P1, "Cancel", true, CANCEL, cost(&[Blue, Blue], 1));
    add_mana(&mut s, P0, ManaType::Green, 4);
    add_mana(&mut s, P1, ManaType::Blue, 8);
    let mut runner = s.build();
    cast_spent(&mut runner, P0, bears, &[]);
    pass_to(&mut runner, P1);
    assert_eq!(cast_spent(&mut runner, P1, cancel, &[bears]), 3);
}

#[test]
fn kopala_taxes_an_activation_only_against_a_permanent() {
    let mut s = scenario();
    s.add_creature_from_oracle(P0, "Kopala, Warden of Waves", 2, 2, KOPALA)
        .with_subtypes(vec!["Merfolk", "Wizard"]);
    let permanent = s
        .add_creature(P0, "Merfolk of the Pearl Trident", 1, 1)
        .with_subtypes(vec!["Merfolk"])
        .id();
    let card = s
        .add_creature_to_graveyard(P0, "Merfolk of the Pearl Trident", 1, 1)
        .with_subtypes(vec!["Merfolk"])
        .id();
    let ooze = s
        .add_creature_from_oracle(P1, "Scavenging Ooze", 2, 2, OOZE)
        .id();
    let icy = s.add_artifact_from_oracle(P1, "Icy Manipulator", ICY).id();
    add_mana(&mut s, P1, ManaType::Green, 8);
    let mut runner = s.build();
    give_turn(&mut runner, P1);
    assert_eq!(activate_spent(&mut runner, P1, ooze, card), 1);
    assert_eq!(activate_spent(&mut runner, P1, icy, permanent), 3);
}

/// The activation at the graveyard pays full price and leaves Hojo's "first"
/// discount for the activation at the permanent.
#[test]
fn hojo_discount_is_not_used_up_by_a_graveyard_target() {
    let mut s = scenario();
    s.add_creature_from_oracle(P0, "Professor Hojo", 2, 2, HOJO);
    let wretch = s
        .add_creature_from_oracle(P0, "Withered Wretch", 2, 2, WRETCH)
        .id();
    let icy = s.add_artifact_from_oracle(P0, "Icy Manipulator", ICY).id();
    let permanent = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let card = bears_in_graveyard(&mut s, P0);
    s.add_card_to_library_top(P0, "Draw A");
    s.add_card_to_library_top(P0, "Draw B");
    add_mana(&mut s, P0, ManaType::Black, 8);
    let mut runner = s.build();
    assert_eq!(activate_spent(&mut runner, P0, wretch, card), 1);
    assert_eq!(activate_spent(&mut runner, P0, icy, permanent), 0);
}

#[test]
fn esior_taxes_a_commander_only_on_the_battlefield() {
    for on_battlefield in [true, false] {
        let mut s = scenario();
        s.add_creature_from_oracle(P0, "Esior, Wardwing Familiar", 1, 3, ESIOR);
        let (target, removal, expected) = if on_battlefield {
            let commander = s.add_creature(P0, "Grizzly Bears", 2, 2).commander().id();
            (commander, murder(&mut s, P1), 6)
        } else {
            let commander = s
                .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
                .commander()
                .id();
            (commander, cremate(&mut s, P1), 1)
        };
        add_mana(&mut s, P1, ManaType::Black, 8);
        let mut runner = s.build();
        give_turn(&mut runner, P1);
        assert_eq!(cast_spent(&mut runner, P1, removal, &[target]), expected);
    }
}

#[test]
fn boreal_elemental_taxes_only_spells_that_target_it() {
    for (targets_elemental, expected) in [(true, 5), (false, 3)] {
        let mut s = scenario();
        let elemental = s
            .add_creature_from_oracle(P0, "Boreal Elemental", 3, 4, BOREAL)
            .id();
        let other = hill_giant(&mut s, P0);
        let murder = murder(&mut s, P1);
        add_mana(&mut s, P1, ManaType::Black, 8);
        let mut runner = s.build();
        give_turn(&mut runner, P1);
        let target = if targets_elemental { elemental } else { other };
        assert_eq!(cast_spent(&mut runner, P1, murder, &[target]), expected);
    }
}

/// The filter a self-cost reduction's "if it targets" phrase parses to.
fn target_cost_filter(name: &str, card_type: &str, text: &str) -> TargetFilter {
    let types = vec![card_type.to_string()];
    let parsed = parse_oracle_text(text, name, &[], &types, &[]);
    parsed
        .statics
        .iter()
        .find_map(|def| {
            let StaticMode::ModifyCost {
                spell_filter: Some(TargetFilter::Typed(typed)),
                ..
            } = &def.mode
            else {
                return None;
            };
            typed.properties.iter().find_map(|prop| match prop {
                FilterProp::Targets { filter } => Some((**filter).clone()),
                _ => None,
            })
        })
        .unwrap_or_else(|| panic!("{name}: no target cost filter in {:?}", parsed.statics))
}

fn names_the_stack(filter: &TargetFilter) -> bool {
    matches!(filter, TargetFilter::And { filters } if filters.contains(&TargetFilter::StackSpell))
}

#[test]
fn target_cost_phrases_keep_card_and_spell() {
    for (name, text) in [
        ("No One Left Behind", NO_ONE_LEFT_BEHIND),
        ("Revoke Demise", REVOKE_DEMISE),
    ] {
        let filter = target_cost_filter(name, "Sorcery", text);
        let TargetFilter::Typed(TypedFilter {
            type_filters,
            properties,
            ..
        }) = &filter
        else {
            panic!("{name}: {filter:?}");
        };
        assert!(type_filters.contains(&TypeFilter::Creature), "{filter:?}");
        assert!(type_filters.contains(&TypeFilter::Card), "{filter:?}");
        assert!(
            properties.contains(&FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            }),
            "{filter:?}"
        );
    }

    for (name, text) in [
        ("Out of Air", OUT_OF_AIR),
        ("Mystical Dispute", MYSTICAL_DISPUTE),
    ] {
        let filter = target_cost_filter(name, "Instant", text);
        assert!(names_the_stack(&filter), "{name}: {filter:?}");
    }

    let filter = target_cost_filter("Brush Off", "Instant", BRUSH_OFF);
    let TargetFilter::Or { filters } = &filter else {
        panic!("Brush Off: {filter:?}");
    };
    assert_eq!(filters.len(), 2, "{filter:?}");
    assert!(filters.iter().all(names_the_stack), "{filter:?}");
}
