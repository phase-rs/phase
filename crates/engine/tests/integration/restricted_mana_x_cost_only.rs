//! Rosheen Meanderer / Elementalist's Palette / Nexos — "Spend this mana only
//! on costs that contain {X}."
//!
//! CR 106.6 (restricted mana spend) + CR 107.3 ({X} placeholder in costs) +
//! CR 202.3e (X contributes 0 to mana value off the stack).
//!
//! These cards previously surfaced as honest coverage red because
//! `ManaSpendRestriction::XCostOnly` was dead in `is_coverage_supported()` and
//! `ManaRestriction::OnlyForXCosts` always rejected spell spends. The PR wires
//! the direct restriction to the spell's total cost, `SpellMeta.total_cost_x`
//! (`suspend_begin_to_cast.rs` pays costs that differ from the printed one).
//!
//! This file exercises the **direct** `OnlyForXCosts` path. It is distinct from
//! `restricted_mana_mv_or_x.rs`, which covers Helga/Troyan's
//! `OnlyForSpellMatchingCostCriteria { HasXInCost, ManaValue(GE, …) }`
//! disjunction — a different restriction shape that happens to mention {X}.
//!
//! Revert-proof: an MV-2 sorcery WITH {X} is allowed only because
//! `meta.total_cost_x` is `Present`; an MV-2 sorcery WITHOUT {X} is rejected. If
//! `OnlyForXCosts` is reverted to `false`, the allowed
//! case flips and these tests fail.

use engine::game::casting::can_cast_object_now;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ManaSpendRestriction, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    parse_mtgjson_mana_cost, CostXSymbol, ManaColor, ManaCost, ManaCostShard, ManaPool,
    ManaRestriction, ManaType, ManaUnit, PaymentContext, SpellMeta,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const X_COST_ONLY_RESTRICTION: ManaRestriction = ManaRestriction::OnlyForXCosts;

const ROSHEEN_MEANDERER: &str =
    "{T}: Add {C}{C}{C}{C}. Spend this mana only on costs that contain {X}.";
const THIEVING_SKYDIVER: &str = "Kicker {X}. X can't be 0. (You may pay an additional {X} as you cast this spell.)\nFlying\nWhen this creature enters, if it was kicked, gain control of target artifact with mana value X or less. If that artifact is an Equipment, attach it to this creature.";
const LANTERN_FLARE: &str = "Cleave {X}{R}{W} (You may cast this spell for its cleave cost. If you do, remove the words in square brackets.)\nLantern Flare deals X damage to target creature or planeswalker and you gain X life. [X is the number of creatures you control.]";
const INGENIOUS_MASTERY: &str = "You may pay {2}{U} rather than pay this spell's mana cost.\nIf the {2}{U} cost was paid, you draw three cards, then an opponent creates two Treasure tokens and they scry 2. If that cost wasn't paid, you draw X cards.";
const MOLTEN_NOTE: &str = "Molten Note deals damage to target creature equal to the amount of mana spent to cast this spell. Untap all creatures you control.\nFlashback {6}{R}{W} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn spell_meta(types: &[&str], cost: &ManaCost) -> SpellMeta {
    SpellMeta {
        types: types.iter().map(|t| t.to_string()).collect(),
        subtypes: Vec::new(),
        keyword_kinds: Vec::new(),
        cast_origin: None,
        mana_value: Some(cost.mana_value()),
        color_count: None,
        colors: Vec::new(),
        has_x_in_cost: cost.has_x(),
        total_cost_x: CostXSymbol::in_any([cost]),
        is_face_down: false,
        cant_spend_mana: false,
        ..Default::default()
    }
}

fn generic_cost(generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: Vec::new(),
        generic,
    }
}

fn x_cost(generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::X],
        generic,
    }
}

#[test]
fn x_cost_only_is_coverage_supported() {
    // Rosheen Meanderer, Elementalist's Palette, Nexos, Rosheen, Roaring Prophet
    // parse to XCostOnly (see oracle.rs mana_spend_restriction_x_cost_only).
    assert!(
        ManaSpendRestriction::XCostOnly.is_coverage_supported(),
        "XCostOnly must be live once OnlyForXCosts gates on total_cost_x"
    );
}

#[test]
fn only_for_x_costs_allows_spell_with_x_rejects_comparable_non_x() {
    // Load-bearing pair: same spell type, comparable off-stack mana value, only
    // the {X} symbol distinguishes eligibility.
    let x_spell = spell_meta(&["Sorcery"], &x_cost(1));
    assert_eq!(x_spell.mana_value, Some(1));
    assert!(x_spell.has_x_in_cost);

    let non_x_spell = spell_meta(&["Sorcery"], &generic_cost(2));
    assert_eq!(non_x_spell.mana_value, Some(2));
    assert!(!non_x_spell.has_x_in_cost);

    assert!(X_COST_ONLY_RESTRICTION.allows_spell(&x_spell));
    assert!(!X_COST_ONLY_RESTRICTION.allows_spell(&non_x_spell));
}

#[test]
fn only_for_x_costs_rejects_no_cost_spell() {
    let spell = spell_meta(&["Instant"], &ManaCost::NoCost);
    assert!(!spell.has_x_in_cost);
    assert!(!X_COST_ONLY_RESTRICTION.allows_spell(&spell));
}

#[test]
fn only_for_x_costs_never_allows_activation() {
    // Ability payments do not yet thread activation-cost X detection through
    // PaymentContext::Activation; the spell half is what this PR makes live.
    assert!(!X_COST_ONLY_RESTRICTION.allows_activation(&["Creature".to_string()], &[], None,));
}

#[test]
fn spend_for_consumes_restricted_mana_only_for_x_spell() {
    let source = ObjectId(42);
    let make_pool = || {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit::new(
            ManaType::Colorless,
            source,
            false,
            vec![X_COST_ONLY_RESTRICTION],
        ));
        pool
    };

    // Rosheen-style: pay an {X} spell (e.g. Fireball class).
    let eligible = spell_meta(&["Sorcery"], &x_cost(0));
    let mut pool = make_pool();
    assert!(
        pool.spend_for(ManaType::Colorless, &PaymentContext::Spell(&eligible))
            .is_some(),
        "restricted mana must pay an X-cost spell"
    );
    assert_eq!(pool.total(), 0);

    // Comparable non-{X} spell: withheld.
    let ineligible = spell_meta(&["Sorcery"], &generic_cost(3));
    let mut pool = make_pool();
    assert!(
        pool.spend_for(ManaType::Colorless, &PaymentContext::Spell(&ineligible))
            .is_none(),
        "restricted mana must not pay a non-X-cost spell"
    );
    assert_eq!(pool.total(), 1);
}

/// Rosheen Meanderer and one basic land per color of `lands`, for `P0`.
fn rosheen_board<T>(
    lands: &[ManaColor],
    setup: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, ObjectId, T) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let rosheen = s
        .add_creature_from_oracle(P0, "Rosheen Meanderer", 4, 4, ROSHEEN_MEANDERER)
        .id();
    s.add_creature(P1, "Grizzly Bears", 2, 2);
    for color in lands {
        s.add_basic_land(P0, *color);
    }
    let extra = setup(&mut s);
    (s.build(), rosheen, extra)
}

fn begin_cast(r: &mut GameRunner, spell: ObjectId) {
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("the cast begins");
}

fn x_range(r: &GameRunner) -> (u32, u32) {
    match r.state().waiting_for {
        WaitingFor::ChooseXValue { min, max, .. } => (min, max),
        ref other => panic!("expected the X choice, got {other:?}"),
    }
}

/// CR 601.2f + CR 702.33a: a kicker {X} is part of the total cost, so Rosheen's mana pays
/// for a kicked Thieving Skydiver, {1}{U} plus {X}, and not for an unkicked one.
#[test]
fn a_kicker_with_x_puts_x_in_the_total_cost() {
    let (mut r, rosheen, skydiver) = rosheen_board(&[ManaColor::Blue; 2], |s| {
        s.add_creature_to_hand(P0, "Thieving Skydiver", 2, 1)
            .from_oracle_text_with_keywords(&["Flying", "Kicker"], THIEVING_SKYDIVER)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
            .id()
    });
    let mut unkicked = GameRunner::from_state(r.state().clone());
    for (r, index) in [(&mut unkicked, 1), (&mut r, 0)] {
        begin_cast(r, skydiver);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ));
        r.act(GameAction::DecideOptionalCost { index })
            .expect("the kicker is decided");
    }
    assert_eq!(unkicked.state().objects[&skydiver].zone, Zone::Stack);
    assert!(!unkicked.state().objects[&rosheen].tapped);

    assert_eq!(x_range(&r), (1, 4));
    r.act(GameAction::ChooseX { value: 4 }).expect("X is 4");
    assert_eq!(r.state().objects[&skydiver].zone, Zone::Stack);
    assert!(r.state().objects[&rosheen].tapped);
}

/// CR 601.2f + CR 118.9: a cleave cost is paid instead of the mana cost, so Lantern Flare
/// cast for {X}{R}{W} takes Rosheen's mana though its printed {1}{W} has no {X}.
#[test]
fn an_alternative_cost_with_x_replaces_a_printed_cost_without_it() {
    let (mut r, rosheen, flare) = rosheen_board(&[ManaColor::Red, ManaColor::White], |s| {
        s.add_spell_to_hand(P0, "Lantern Flare", true)
            .from_oracle_text_with_keywords(&["cleave"], LANTERN_FLARE)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
            .id()
    });
    begin_cast(&mut r, flare);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ));
    r.act(GameAction::ChooseAlternativeCast {
        choice: AlternativeCastDecision::Alternative,
    })
    .expect("the cleave cost is chosen");
    let bears = r
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| r.state().objects[id].controller == P1)
        .expect("the opponent controls the Bears");
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(bears)],
    })
    .expect("the Bears are targeted");
    assert_eq!(x_range(&r), (0, 4));
    r.act(GameAction::ChooseX { value: 4 }).expect("X is 4");
    assert_eq!(r.state().objects[&flare].zone, Zone::Stack);
    assert!(r.state().objects[&rosheen].tapped);
}

/// CR 601.2f + CR 702.34a: Molten Note's flashback cost {6}{R}{W} has no {X}, so Rosheen's
/// mana can't pay it even though the printed {X}{R}{W} has one.
#[test]
fn an_alternative_cost_without_x_replaces_a_printed_cost_with_it() {
    for (lands, castable) in [(4, false), (8, true)] {
        let mut colors = vec![ManaColor::Red; lands - 1];
        colors.push(ManaColor::White);
        let (r, _, (hand, graveyard)) = rosheen_board(&colors, |s| {
            let note = |card: &mut engine::game::scenario::CardBuilder<'_>| {
                card.from_oracle_text_with_keywords(&["Flashback"], MOLTEN_NOTE)
                    .with_mana_cost(parse_mtgjson_mana_cost("{X}{R}{W}"))
                    .id()
            };
            (
                note(&mut s.add_spell_to_hand(P0, "Molten Note", false)),
                note(&mut s.add_spell_to_graveyard(P0, "Molten Note", false)),
            )
        });
        assert!(can_cast_object_now(r.state(), P0, hand), "{lands} lands");
        assert_eq!(
            can_cast_object_now(r.state(), P0, graveyard),
            castable,
            "{lands} lands"
        );
    }
}

/// CR 601.2f + CR 118.9: Ingenious Mastery may be cast for {2}{U} rather than {X}{2}{U}.
/// Only the printed cost has an {X}, so only it can use Rosheen's mana.
#[test]
fn an_optional_alternative_cost_is_offered_only_for_mana_it_accepts() {
    for (islands, offered) in [(1, false), (3, true)] {
        let (mut r, rosheen, mastery) = rosheen_board(&vec![ManaColor::Blue; islands], |s| {
            s.add_spell_to_hand_from_oracle(P0, "Ingenious Mastery", false, INGENIOUS_MASTERY)
                .with_mana_cost(parse_mtgjson_mana_cost("{X}{2}{U}"))
                .id()
        });
        begin_cast(&mut r, mastery);
        assert_eq!(
            matches!(r.state().waiting_for, WaitingFor::OptionalCostChoice { .. }),
            offered,
            "{islands} Islands: {:?}",
            r.state().waiting_for
        );
        if offered {
            let mut alternative = GameRunner::from_state(r.state().clone());
            alternative
                .act(GameAction::DecideOptionalCost { index: 0 })
                .expect("{2}{U} is paid instead");
            assert_eq!(alternative.state().objects[&mastery].zone, Zone::Stack);
            assert!(!alternative.state().objects[&rosheen].tapped);
            r.act(GameAction::DecideOptionalCost { index: 1 })
                .expect("the printed cost is paid");
        }
        assert_eq!(x_range(&r), (0, islands as u32 + 1));
        r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
        assert_eq!(r.state().objects[&mastery].zone, Zone::Stack);
        assert!(r.state().objects[&rosheen].tapped);
    }
}
