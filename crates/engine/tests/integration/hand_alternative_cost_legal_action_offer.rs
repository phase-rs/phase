//! CR 118.9 + CR 601.2b: a hand card with a keyword alternative cost (Impending,
//! Prototype, More Than Meets the Eye, Mutate, Bestow, and structurally Awaken and
//! Cleave) is a legal cast whenever ANY of its cost routes is affordable. The
//! legal-action layer used to list such a card only when its printed mana cost
//! was payable (or under Omniscience), so a player holding exactly the alternative
//! cost was never offered the cast.
//!
//! Every row asserts both halves of the contract: `legal_actions` lists the
//! `CastSpell`, and performing exactly that offered action completes with the
//! outcome the card's Oracle text derives. Tests for the earlier Impending offer
//! (`overlord_impending_offer_2859`) send `CastSpell` straight to the handler and
//! never consult `legal_actions`, so they could not see this gap.

use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, CastingVariant, GameState, PersistedGameState,
    PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const OMNISCIENCE: &str = "You may cast spells from your hand without paying their mana costs.";

/// Verbatim Oracle text (Scryfall), Overlord of the Mistmoors {5}{W}{W}. It is not
/// in the integration fixture, so it is built from its text with real lands.
const MISTMOORS_ORACLE: &str = "Impending 4\u{2014}{2}{W}{W} (If you cast this spell for its impending cost, it enters with four time counters and isn't a creature until the last is removed. At the beginning of your end step, remove a time counter from it.)\nWhenever this permanent enters or attacks, create two 2/1 white Insect creature tokens with flying.";

/// Verbatim Oracle text (Scryfall), Trickster's Elk {2}{G}. Not in the fixture.
const TRICKSTERS_ELK_ORACLE: &str = "Bestow {1}{G} (If you cast this card for its bestow cost, it's an Aura spell with enchant creature. It becomes a creature again if it's not attached.)\nEnchanted creature loses all abilities and is a green Elk creature with base power and toughness 3/3.";

/// Put exactly `count` mana of one type in P0's pool.
fn add_mana(runner: &mut GameRunner, mana: ManaType, count: usize) {
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for _ in 0..count {
        pool.add(ManaUnit::new(mana, ObjectId(0), false, vec![]));
    }
}

/// The `CastSpell` action `legal_actions` offers for `id`, if any.
fn offered_cast(runner: &GameRunner, id: ObjectId) -> Option<GameAction> {
    engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .find(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id),
        )
}

/// How the spell `id` currently on the stack was cast.
fn stacked_variant(runner: &GameRunner, id: ObjectId) -> Option<CastingVariant> {
    runner
        .state()
        .stack
        .iter()
        .find_map(|entry| match &entry.kind {
            StackEntryKind::Spell {
                casting_variant, ..
            } if entry.id == id => Some(*casting_variant),
            _ => None,
        })
}

/// Perform exactly the `CastSpell` that `legal_actions` offers for `id`, answer any
/// target prompt with the first legal target, and resolve the stack. Returns how
/// the spell sat on the stack (so a test can see which cost route was taken).
fn perform_offered_cast(runner: &mut GameRunner, id: ObjectId) -> CastingVariant {
    let offered = offered_cast(runner, id).expect("legal_actions must offer the cast");
    runner
        .act(offered)
        .expect("the offered cast must be accepted");
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        ) {
            runner
                .choose_first_legal_target()
                .expect("a legal target exists");
        }
    }
    let variant = stacked_variant(runner, id).unwrap_or_else(|| {
        panic!(
            "the offered cast must put the spell on the stack, waiting_for = {:?}",
            runner.state().waiting_for
        )
    });
    runner.advance_until_stack_empty();
    if let WaitingFor::MutateMergeChoice { .. } = runner.state().waiting_for {
        runner
            .act(GameAction::ChooseMutateMergeSide {
                side: engine::game::merge::MergeSide::Top,
            })
            .expect("mutate side choice");
        runner.advance_until_stack_empty();
    }
    variant
}

fn pool_total(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn is_creature(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

fn cost(generic: u32, shards: Vec<ManaCostShard>) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

/// A scenario in main phase with `name` (a real fixture card) in P0's hand.
fn real_card_in_hand(name: &str) -> (GameScenario, ObjectId) {
    let db = load_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let id = scenario.add_real_card(P0, name, Zone::Hand, db);
    (scenario, id)
}

fn build(scenario: GameScenario) -> GameRunner {
    let db = load_db().expect("integration fixture");
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
}

// ---------------------------------------------------------------------------
// V1 / V3: Overlord of the Balemurk, Impending 5-{1}{B}, printed {3}{B}{B}
// ---------------------------------------------------------------------------

/// CR 702.176a + CR 118.9: with only {1}{B} available, the impending cast is the
/// only affordable route and must be offered and performable.
#[test]
fn balemurk_with_only_the_impending_cost_is_offered_and_cast_for_it() {
    let (scenario, balemurk) = real_card_in_hand("Overlord of the Balemurk");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 2);

    let variant = perform_offered_cast(&mut runner, balemurk);

    assert_eq!(variant, CastingVariant::Impending);
    let state = runner.state();
    assert_eq!(state.objects[&balemurk].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&balemurk]
            .counters(Reader::Outside)
            .get(&CounterType::Time)
            .copied(),
        Some(5),
        "Impending 5 enters with five time counters"
    );
    assert!(
        !is_creature(&runner, balemurk),
        "not a creature while a time counter remains"
    );
    assert_eq!(pool_total(&runner), 0, "exactly {{1}}{{B}} is spent");
}

/// Reach-guard sibling of the row above: with both costs affordable the player is
/// asked, so the alt-only offer is the case the new candidate unlocks, not a
/// change to the both-affordable prompt.
#[test]
fn balemurk_with_both_costs_affordable_still_asks_which_to_pay() {
    let (scenario, balemurk) = real_card_in_hand("Overlord of the Balemurk");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 5);

    let offered = offered_cast(&runner, balemurk).expect("both costs affordable: offered");
    runner.act(offered).expect("offered cast accepted");

    match &runner.state().waiting_for {
        WaitingFor::AlternativeCastChoice {
            keyword,
            normal_cost,
            alternative_cost,
            ..
        } => {
            assert_eq!(*keyword, AlternativeCastKeyword::Impending);
            assert_eq!(
                *normal_cost,
                cost(3, vec![ManaCostShard::Black, ManaCostShard::Black])
            );
            assert_eq!(*alternative_cost, Some(cost(1, vec![ManaCostShard::Black])));
        }
        other => panic!("expected AlternativeCastChoice(Impending), got {other:?}"),
    }
}

/// CR 601.2b + CR 118.9: when neither cost is payable there is no offer, and the
/// handler refuses a direct attempt. Paired with the positive 2-black row.
#[test]
fn balemurk_with_neither_cost_affordable_is_not_offered() {
    // Positive reach-guard: the same card with {1}{B} is offered.
    let (scenario, balemurk) = real_card_in_hand("Overlord of the Balemurk");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 2);
    assert!(
        offered_cast(&runner, balemurk).is_some(),
        "reach-guard: {{1}}{{B}} is offered"
    );

    for black in [1usize, 0] {
        let (scenario, balemurk) = real_card_in_hand("Overlord of the Balemurk");
        let mut runner = build(scenario);
        add_mana(&mut runner, ManaType::Black, black);
        assert!(
            offered_cast(&runner, balemurk).is_none(),
            "{black} black mana pays neither cost, so there must be no offer"
        );
        let card_id = runner.state().objects[&balemurk].card_id;
        assert!(
            runner
                .act(GameAction::CastSpell {
                    object_id: balemurk,
                    card_id,
                    targets: vec![],
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                })
                .is_err(),
            "a direct cast with {black} black mana must be refused"
        );
    }
}

/// Timing siblings: {1}{B} is available, but the spell is a sorcery-speed
/// permanent, so outside the main phase or over a non-empty stack it is not
/// offered. This keeps the 2-black positive from passing for a timing reason.
#[test]
fn balemurk_with_the_impending_cost_is_not_offered_when_timing_forbids() {
    // Reach-guard: main phase, empty stack, offered.
    let (scenario, balemurk) = real_card_in_hand("Overlord of the Balemurk");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 2);
    assert!(offered_cast(&runner, balemurk).is_some());

    // Not a main phase.
    let (mut scenario, balemurk) = real_card_in_hand("Overlord of the Balemurk");
    scenario.at_phase(Phase::BeginCombat);
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 2);
    assert!(
        offered_cast(&runner, balemurk).is_none(),
        "a sorcery-speed permanent is not offered in the beginning of combat step"
    );

    // Main phase, but a spell is on the stack.
    let db = load_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let balemurk = scenario.add_real_card(P0, "Overlord of the Balemurk", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Red, 1);
    add_mana(&mut runner, ManaType::Black, 2);
    let bolt_cast = offered_cast(&runner, bolt).expect("Lightning Bolt is offered");
    runner.act(bolt_cast).expect("cast Lightning Bolt");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner.choose_first_legal_target().expect("bolt target");
    }
    assert!(
        !runner.state().stack.is_empty(),
        "Lightning Bolt is on the stack"
    );
    assert!(
        offered_cast(&runner, balemurk).is_none(),
        "a sorcery-speed permanent is not offered over a non-empty stack"
    );
}

// ---------------------------------------------------------------------------
// V2: Overlord of the Mistmoors with real lands (the Cantrip shape)
// ---------------------------------------------------------------------------

fn mistmoors_with_plains(plains: usize) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mistmoors = scenario
        .add_creature_to_hand_from_oracle(P0, "Overlord of the Mistmoors", 6, 6, MISTMOORS_ORACLE)
        .with_mana_cost(cost(5, vec![ManaCostShard::White, ManaCostShard::White]))
        .from_oracle_text_with_keywords(&["Impending"], MISTMOORS_ORACLE)
        .id();
    for _ in 0..plains {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    (scenario.build(), mistmoors)
}

/// CR 702.176a: four Plains pay Impending 4-{2}{W}{W} (not the printed {5}{W}{W}).
#[test]
fn mistmoors_with_four_plains_is_cast_for_impending_and_makes_two_insects() {
    let (mut runner, mistmoors) = mistmoors_with_plains(4);
    assert!(
        runner.state().objects[&mistmoors]
            .keywords
            .iter()
            .any(|k| matches!(k, Keyword::Impending { .. })),
        "reach-guard: the Oracle build carries Impending"
    );

    let variant = perform_offered_cast(&mut runner, mistmoors);

    assert_eq!(variant, CastingVariant::Impending);
    let state = runner.state();
    assert_eq!(state.objects[&mistmoors].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&mistmoors]
            .counters(Reader::Outside)
            .get(&CounterType::Time)
            .copied(),
        Some(4)
    );
    assert!(!is_creature(&runner, mistmoors));
    let insects: Vec<_> = state
        .objects
        .values()
        .filter(|o| {
            o.zone == Zone::Battlefield
                && o.is_token
                && o.card_types.subtypes.iter().any(|s| s == "Insect")
        })
        .collect();
    assert_eq!(insects.len(), 2, "the enters trigger creates two Insects");
    assert!(
        insects
            .iter()
            .all(|o| o.keywords.iter().any(|k| matches!(k, Keyword::Flying))),
        "the Insects have flying"
    );
}

/// Three Plains cannot pay {2}{W}{W}; the four-Plains row above is the reach-guard.
#[test]
fn mistmoors_with_three_plains_is_not_offered() {
    let (runner, mistmoors) = mistmoors_with_plains(4);
    assert!(
        offered_cast(&runner, mistmoors).is_some(),
        "reach-guard: four Plains are offered"
    );
    let (runner, mistmoors) = mistmoors_with_plains(3);
    assert!(
        offered_cast(&runner, mistmoors).is_none(),
        "three Plains pay neither {{2}}{{W}}{{W}} nor {{5}}{{W}}{{W}}"
    );
}

// ---------------------------------------------------------------------------
// V4: Omniscience + Impending, the two-authority board, is unchanged
// ---------------------------------------------------------------------------

/// CR 118.9a: under Omniscience the casting election menu is the N-way
/// `CastingVariantChoice` in a fixed order. Preservation row: the order is the one
/// measured at base (free, printed, impending).
#[test]
fn omniscience_with_impending_keeps_its_election_menu() {
    let db = load_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Omniscience", 0, 0)
        .as_enchantment()
        .from_oracle_text(OMNISCIENCE);
    let balemurk = scenario.add_real_card(P0, "Overlord of the Balemurk", Zone::Hand, db);
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 5);

    let options: Vec<CastingVariant> =
        engine::game::casting::current_casting_variant_choice_options(runner.state(), P0, balemurk)
            .into_iter()
            .map(|option| option.variant)
            .collect();

    assert_eq!(options.len(), 3, "options: {options:?}");
    assert!(
        matches!(options[0], CastingVariant::HandPermission { .. }),
        "options: {options:?}"
    );
    assert_eq!(options[1], CastingVariant::Normal, "options: {options:?}");
    assert_eq!(
        options[2],
        CastingVariant::Impending,
        "options: {options:?}"
    );
}

// ---------------------------------------------------------------------------
// Granted alternative + printed alternative: the optional printed-cost cast stays
// ---------------------------------------------------------------------------

/// Henzie "Toolbox" Torre's static text (the part that grants blitz).
const HENZIE_ORACLE: &str = "Each creature spell you cast with mana value 4 or greater has blitz. The blitz cost is equal to its mana cost.";

/// P0 holds Overlord of the Balemurk ({3}{B}{B}, Impending 5-{1}{B}) while a
/// Henzie-style static gives it blitz at its own mana cost.
fn balemurk_under_henzie() -> (GameRunner, ObjectId) {
    let db = load_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Henzie \"Toolbox\" Torre", 3, 3)
        .from_oracle_text(HENZIE_ORACLE);
    let balemurk = scenario.add_real_card(P0, "Overlord of the Balemurk", Zone::Hand, db);
    (build(scenario), balemurk)
}

fn menu_variants(runner: &GameRunner) -> Vec<CastingVariant> {
    match &runner.state().waiting_for {
        WaitingFor::CastingVariantChoice { options, .. } => {
            options.iter().map(|option| option.variant).collect()
        }
        other => panic!("expected CastingVariantChoice, got {other:?}"),
    }
}

/// CR 118.9b + CR 601.2b: alternative costs are optional. With Blitz (granted) and
/// Impending (printed) both available and the printed {3}{B}{B} payable, the
/// N-way election must still contain the ordinary cast; electing it pays
/// {3}{B}{B} and yields a plain creature (no time counters, not blitzed).
#[test]
fn granted_blitz_and_impending_menu_keeps_the_printed_cost_cast() {
    let (mut runner, balemurk) = balemurk_under_henzie();
    add_mana(&mut runner, ManaType::Black, 5);

    let offered = offered_cast(&runner, balemurk).expect("the cast is offered");
    runner.act(offered).expect("offered cast accepted");

    let variants = menu_variants(&runner);
    for expected in [
        CastingVariant::Normal,
        CastingVariant::Blitz,
        CastingVariant::Impending,
    ] {
        assert!(variants.contains(&expected), "menu: {variants:?}");
    }
    assert_eq!(variants.len(), 3, "menu: {variants:?}");
    let normal = variants
        .iter()
        .position(|variant| *variant == CastingVariant::Normal)
        .unwrap();

    runner
        .act(GameAction::ChooseCastingVariant { index: normal })
        .expect("electing the printed-cost cast");
    // The printed cost is elected: no further Normal-vs-alternative question.
    assert_eq!(
        stacked_variant(&runner, balemurk),
        Some(CastingVariant::Normal),
        "waiting_for = {:?}",
        runner.state().waiting_for
    );
    assert_eq!(pool_total(&runner), 0, "{{3}}{{B}}{{B}} is spent");
    runner.advance_until_stack_empty();

    let object = &runner.state().objects[&balemurk];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(
        object
            .counters(Reader::Outside)
            .get(&CounterType::Time)
            .copied(),
        None
    );
    assert!(is_creature(&runner, balemurk));
    assert!(
        !object.keywords.iter().any(|k| matches!(k, Keyword::Haste)),
        "a plain cast is not blitzed"
    );
}

/// Sibling: with only {1}{B} the printed {3}{B}{B} and the blitz cost (equal to
/// it) are both unaffordable, so `Normal` is filtered out of the election and the
/// sole payable route (Impending) is cast directly.
#[test]
fn granted_blitz_and_impending_menu_drops_the_unaffordable_printed_cost() {
    let (mut runner, balemurk) = balemurk_under_henzie();
    add_mana(&mut runner, ManaType::Black, 2);

    let options: Vec<CastingVariant> =
        engine::game::casting::current_casting_variant_choice_options(runner.state(), P0, balemurk)
            .into_iter()
            .map(|option| option.variant)
            .collect();
    assert_eq!(
        options,
        vec![CastingVariant::Impending],
        "options: {options:?}"
    );

    let variant = perform_offered_cast(&mut runner, balemurk);
    assert_eq!(variant, CastingVariant::Impending);
    assert_eq!(
        runner.state().objects[&balemurk]
            .counters(Reader::Outside)
            .get(&CounterType::Time)
            .copied(),
        Some(5)
    );
}

// ---------------------------------------------------------------------------
// V5: Prototype
// ---------------------------------------------------------------------------

/// CR 702.160a + CR 719.3: Arcane Proxy {7} with Prototype {1}{U}{U} 2/1; exactly
/// {1}{U}{U} is offered and the permanent is the 2/1 prototyped version.
#[test]
fn arcane_proxy_with_only_the_prototype_cost_is_offered_and_prototyped() {
    let (scenario, proxy) = real_card_in_hand("Arcane Proxy");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Blue, 3);

    let variant = perform_offered_cast(&mut runner, proxy);

    assert_eq!(variant, CastingVariant::Prototype);
    let state = runner.state();
    let obj = &state.objects[&proxy];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert!(obj.prototype_form.is_some(), "cast prototyped");
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(2), Some(1))
    );
    assert_eq!(pool_total(&runner), 0);
}

#[test]
fn arcane_proxy_with_two_blue_is_not_offered() {
    let (scenario, proxy) = real_card_in_hand("Arcane Proxy");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Blue, 3);
    assert!(offered_cast(&runner, proxy).is_some(), "reach-guard: 3 U");
    let (scenario, proxy) = real_card_in_hand("Arcane Proxy");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Blue, 2);
    assert!(offered_cast(&runner, proxy).is_none());
}

// ---------------------------------------------------------------------------
// V6: More Than Meets the Eye
// ---------------------------------------------------------------------------

/// CR 702.162a + CR 118.6a + CR 712.6b: Flamewar, Brash Veteran (printed {1}{B}{R})
/// with exactly {B}{R} is cast converted. The converted face has no mana cost, so
/// the NoCost guard must not reject the MTMTE route.
#[test]
fn flamewar_with_only_the_mtmte_cost_is_offered_and_cast_converted() {
    let (scenario, flamewar) = real_card_in_hand("Flamewar, Brash Veteran");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 1);
    add_mana(&mut runner, ManaType::Red, 1);

    let variant = perform_offered_cast(&mut runner, flamewar);

    assert_eq!(variant, CastingVariant::MoreThanMeetsTheEye);
    let state = runner.state();
    assert_eq!(state.objects[&flamewar].zone, Zone::Battlefield);
    assert!(
        state.objects[&flamewar].transformed,
        "cast converted: the back face is up"
    );
    assert_eq!(pool_total(&runner), 0);
}

#[test]
fn flamewar_with_only_red_is_not_offered() {
    let (scenario, flamewar) = real_card_in_hand("Flamewar, Brash Veteran");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Black, 1);
    add_mana(&mut runner, ManaType::Red, 1);
    assert!(
        offered_cast(&runner, flamewar).is_some(),
        "reach-guard: {{B}}{{R}}"
    );
    let (scenario, flamewar) = real_card_in_hand("Flamewar, Brash Veteran");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Red, 1);
    assert!(offered_cast(&runner, flamewar).is_none());
}

// ---------------------------------------------------------------------------
// V7: Mutate
// ---------------------------------------------------------------------------

fn gemrazer_with_host(subtypes: Option<Vec<&str>>) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let (mut scenario, gemrazer) = real_card_in_hand("Gemrazer");
    let host = subtypes.map(|subtypes| {
        scenario
            .add_creature(P0, "Host Creature", 2, 2)
            .with_subtypes(subtypes)
            .id()
    });
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Green, 3);
    (runner, gemrazer, host)
}

/// CR 702.140a: Gemrazer {3}{G} with Mutate {1}{G}{G}; three Forests and a
/// non-Human creature you own: the mutate cast is offered and merges.
#[test]
fn gemrazer_with_a_non_human_host_is_offered_and_mutates_onto_it() {
    let (mut runner, gemrazer, host) = gemrazer_with_host(Some(vec!["Bear"]));
    let host = host.expect("host");

    let variant = perform_offered_cast(&mut runner, gemrazer);

    assert_eq!(variant, CastingVariant::Mutate);
    let state = runner.state();
    // CR 731.2c: the merged permanent keeps the surviving creature's object id.
    assert_eq!(state.objects[&host].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&host].merged_components.len(),
        2,
        "the host and Gemrazer are one merged permanent"
    );
    assert_eq!(pool_total(&runner), 0);
}

#[test]
fn gemrazer_without_a_legal_host_is_not_offered() {
    // Reach-guard: a non-Human host makes the cast offered.
    let (runner, gemrazer, _) = gemrazer_with_host(Some(vec!["Bear"]));
    assert!(offered_cast(&runner, gemrazer).is_some());
    // No creature at all.
    let (runner, gemrazer, _) = gemrazer_with_host(None);
    assert!(
        offered_cast(&runner, gemrazer).is_none(),
        "no creature to merge with"
    );
    // Hostile: the only creature is a Human, which Mutate cannot target.
    let (runner, gemrazer, _) = gemrazer_with_host(Some(vec!["Human"]));
    assert!(
        offered_cast(&runner, gemrazer).is_none(),
        "a Human is not a legal mutate target"
    );
}

// ---------------------------------------------------------------------------
// V8: Bestow (Trickster's Elk, whose bestow cost is below its printed cost)
// ---------------------------------------------------------------------------

fn elk_with_forests(
    forests: usize,
    with_creature: bool,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elk = scenario
        .add_creature_to_hand_from_oracle(P0, "Trickster's Elk", 2, 2, TRICKSTERS_ELK_ORACLE)
        .with_mana_cost(cost(2, vec![ManaCostShard::Green]))
        .from_oracle_text_with_keywords(&["Bestow"], TRICKSTERS_ELK_ORACLE)
        .id();
    let host = with_creature.then(|| scenario.add_creature(P0, "Host Creature", 2, 2).id());
    for _ in 0..forests {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let mut runner = scenario.build();
    // The real card is an Enchantment Creature; a bestowed Aura that is not an
    // enchantment card would fall off as a state-based action.
    let obj = runner.state_mut().objects.get_mut(&elk).expect("elk");
    obj.card_types.core_types.push(CoreType::Enchantment);
    obj.base_card_types = obj.card_types.clone();
    (runner, elk, host)
}

/// CR 702.103a: two Forests pay Bestow {1}{G} but not the printed {2}{G}.
#[test]
fn trickster_elk_with_only_the_bestow_cost_is_offered_and_attaches() {
    let (mut runner, elk, host) = elk_with_forests(2, true);
    let host = host.expect("host");
    assert!(
        runner.state().objects[&elk]
            .keywords
            .iter()
            .any(|k| matches!(k, Keyword::Bestow(_))),
        "reach-guard: the Oracle build carries Bestow"
    );

    let variant = perform_offered_cast(&mut runner, elk);

    assert_eq!(variant, CastingVariant::Bestow);
    let state = runner.state();
    assert_eq!(state.objects[&elk].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&elk].attached_to,
        Some(AttachTarget::Object(host)),
        "bestowed: an Aura attached to the host"
    );
}

#[test]
fn trickster_elk_bestow_is_not_offered_without_a_host_or_mana() {
    // Reach-guard: two Forests and a creature.
    let (runner, elk, _) = elk_with_forests(2, true);
    assert!(offered_cast(&runner, elk).is_some());
    // No creature to enchant: the printed {2}{G} is also unaffordable.
    let (runner, elk, _) = elk_with_forests(2, false);
    assert!(
        offered_cast(&runner, elk).is_none(),
        "no creature to enchant"
    );
}

#[test]
fn trickster_elk_with_both_costs_affordable_still_asks() {
    let (mut runner, elk, _) = elk_with_forests(3, true);
    let offered = offered_cast(&runner, elk).expect("offered");
    runner.act(offered).expect("accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AlternativeCastChoice {
                keyword: AlternativeCastKeyword::Bestow,
                ..
            }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

// ---------------------------------------------------------------------------
// V9: Awaken and Cleave. SYNTHETIC: no printed card has such a keyword cost
// below its printed cost, so a real card's mana cost is restamped.
// ---------------------------------------------------------------------------

fn restamp_mana_cost(runner: &mut GameRunner, id: ObjectId, mana_cost: ManaCost) {
    let obj = runner.state_mut().objects.get_mut(&id).expect("object");
    obj.mana_cost = mana_cost;
}

/// SYNTHETIC: Rush of Ice (Tap target creature; Awaken 3-{4}{U}, printed {U})
/// restamped to a printed {9}. A creature an opponent controls is its spell target.
fn rush_of_ice_with(land_in_play: bool, pool_blue: usize) -> (GameRunner, ObjectId) {
    let (mut scenario, rush) = real_card_in_hand("Rush of Ice");
    scenario.add_creature(P1, "Opposing Creature", 2, 2);
    if land_in_play {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = build(scenario);
    restamp_mana_cost(&mut runner, rush, cost(9, vec![]));
    add_mana(&mut runner, ManaType::Blue, pool_blue);
    (runner, rush)
}

#[test]
fn synthetic_awaken_with_only_the_awaken_cost_is_offered_and_awakens() {
    let (mut runner, rush) = rush_of_ice_with(true, 5);

    let variant = perform_offered_cast(&mut runner, rush);

    assert_eq!(variant, CastingVariant::Awaken);
    assert_eq!(
        pool_total(&runner),
        0,
        "the awaken cost {{4}}{{U}} is spent"
    );
    let awakened = runner.state().objects.values().any(|o| {
        o.zone == Zone::Battlefield
            && o.card_types.core_types.contains(&CoreType::Land)
            && o.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                == Some(3)
    });
    assert!(
        awakened,
        "Awaken puts three +1/+1 counters on the target land"
    );
}

#[test]
fn synthetic_awaken_without_a_land_is_not_offered() {
    let (runner, rush) = rush_of_ice_with(true, 5);
    assert!(
        offered_cast(&runner, rush).is_some(),
        "reach-guard: with a land"
    );
    let (runner, rush) = rush_of_ice_with(false, 5);
    assert!(offered_cast(&runner, rush).is_none(), "no land to awaken");
}

/// SYNTHETIC: Dig Up (Cleave {1}{B}{B}{G}) restamped to a printed {9}.
fn dig_up_with(pool_black: usize, pool_green: usize) -> (GameRunner, ObjectId) {
    let (scenario, dig_up) = real_card_in_hand("Dig Up");
    let mut runner = build(scenario);
    restamp_mana_cost(&mut runner, dig_up, cost(9, vec![]));
    add_mana(&mut runner, ManaType::Black, pool_black);
    add_mana(&mut runner, ManaType::Green, pool_green);
    (runner, dig_up)
}

#[test]
fn synthetic_cleave_with_only_the_cleave_cost_is_offered_and_cast_cleaved() {
    let (mut runner, dig_up) = dig_up_with(3, 1);
    assert!(
        runner.state().objects[&dig_up].cleave_variant.is_some(),
        "reach-guard: the cleave variant was parsed"
    );

    let variant = perform_offered_cast(&mut runner, dig_up);

    assert_eq!(variant, CastingVariant::Cleave);
    assert_eq!(
        pool_total(&runner),
        0,
        "the cleave cost {{1}}{{B}}{{B}}{{G}} is spent"
    );
}

#[test]
fn synthetic_cleave_short_of_the_cleave_cost_is_not_offered() {
    let (runner, dig_up) = dig_up_with(3, 1);
    assert!(
        offered_cast(&runner, dig_up).is_some(),
        "reach-guard: full cost"
    );
    let (runner, dig_up) = dig_up_with(2, 1);
    assert!(offered_cast(&runner, dig_up).is_none());
}

// ---------------------------------------------------------------------------
// V10: controls that are already correct and must stay so
// ---------------------------------------------------------------------------

/// Warp is chosen by `prepare_spell_cast` precedence, so it was never hidden.
#[test]
fn quantum_riddler_warp_stays_offered_with_only_the_warp_cost() {
    let (scenario, riddler) = real_card_in_hand("Quantum Riddler");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Blue, 2);
    assert!(
        offered_cast(&runner, riddler).is_some(),
        "{{1}}{{U}} pays Warp"
    );

    let (scenario, riddler) = real_card_in_hand("Quantum Riddler");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Blue, 1);
    assert!(
        offered_cast(&runner, riddler).is_none(),
        "one blue pays neither"
    );
}

/// Evoke is an unconditional candidate, the pattern the fix extends.
#[test]
fn mulldrifter_evoke_stays_offered_with_only_the_evoke_cost() {
    let (scenario, mulldrifter) = real_card_in_hand("Mulldrifter");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Blue, 3);
    assert!(
        offered_cast(&runner, mulldrifter).is_some(),
        "{{2}}{{U}} pays Evoke"
    );

    let (scenario, mulldrifter) = real_card_in_hand("Mulldrifter");
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Blue, 2);
    assert!(offered_cast(&runner, mulldrifter).is_none());
}

// ---------------------------------------------------------------------------
// V10b: an alternative cost with a non-mana part, beside a mana source that is
// sacrificed (Lotus Petal, Black Lotus). When that part can't be paid, the cast
// handler falls through to the printed cost, whose payment stops at the choice of
// the source to sacrifice. The trial run of the offered action therefore succeeds
// and can't reveal that neither cost is payable.
// ---------------------------------------------------------------------------

/// Verbatim Oracle text (Scryfall), Grief {2}{B}{B}. Not in the fixture.
const GRIEF_ORACLE: &str = "Menace\nWhen this creature enters, target opponent reveals their hand. You choose a nonland card from it. That player discards that card.\nEvoke\u{2014}Exile a black card from your hand.";

/// Verbatim Oracle text (Scryfall), Endurance {1}{G}{G}. Not in the fixture.
const ENDURANCE_ORACLE: &str = "Flash\nReach\nWhen this creature enters, up to one target player puts all the cards from their graveyard on the bottom of their library in a random order.\nEvoke\u{2014}Exile a green card from your hand.";

/// P0's main phase with `card` and `hand` in hand and the named cards in play and
/// in the graveyard.
fn non_mana_cost_board(
    card: &str,
    hand: &[&str],
    battlefield: &[&str],
    graveyard: &[&str],
) -> (GameRunner, ObjectId) {
    let db = load_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for (names, zone) in [
        (hand, Zone::Hand),
        (battlefield, Zone::Battlefield),
        (graveyard, Zone::Graveyard),
    ] {
        for name in names {
            scenario.add_real_card(P0, name, zone, db);
        }
    }
    let id = match card {
        "Grief" => scenario
            .add_creature_to_hand_from_oracle(P0, card, 3, 2, GRIEF_ORACLE)
            .with_mana_cost(cost(2, vec![ManaCostShard::Black, ManaCostShard::Black]))
            .id(),
        "Endurance" => scenario
            .add_creature_to_hand_from_oracle(P0, card, 3, 4, ENDURANCE_ORACLE)
            .with_mana_cost(cost(1, vec![ManaCostShard::Green, ManaCostShard::Green]))
            .id(),
        _ => scenario.add_real_card(P0, card, Zone::Hand, db),
    };
    (build(scenario), id)
}

/// The object named `name`, which must be unique on the board.
fn zone_of(runner: &GameRunner, name: &str) -> Zone {
    let mut found = runner.state().objects.values().filter(|o| o.name == name);
    let zone = found.next().expect("the named card exists").zone;
    assert!(found.next().is_none(), "{name} must be unique");
    zone
}

/// The state once `id` has been cast, if some sequence of answers to the prompts of
/// `action` gets there without canceling. `budget` bounds the actions tried.
fn completed_cast(
    runner: &GameRunner,
    id: ObjectId,
    action: GameAction,
    budget: &mut usize,
) -> Option<GameRunner> {
    *budget = budget.checked_sub(1).expect("the search stays small");
    let mut next = GameRunner::from_state(runner.state().clone());
    next.act(action).ok()?;
    if matches!(next.state().waiting_for, WaitingFor::Priority { .. }) {
        return stacked_variant(&next, id).is_some().then_some(next);
    }
    engine::ai_support::legal_actions(next.state())
        .into_iter()
        .filter(|answer| !matches!(answer, GameAction::CancelCast))
        .find_map(|answer| completed_cast(&next, id, answer, budget))
}

/// The mana spent to cast `id`, which is on the stack.
fn mana_spent(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .stack
        .iter()
        .find_map(|entry| match &entry.kind {
            StackEntryKind::Spell {
                actual_mana_spent, ..
            } if entry.id == id => Some(*actual_mana_spent),
            _ => None,
        })
        .expect("the spell is on the stack")
}

/// CR 118.3 + CR 601.2h + CR 702.74a: with too little mana and no card of its color
/// to exile, an Incarnation can be cast for neither cost and is not offered, whether
/// or not the mana source is one that is sacrificed.
#[test]
fn incarnations_without_a_card_to_exile_are_not_offered_beside_a_sacrificed_source() {
    let mut offered = Vec::new();
    for (card, land) in [
        ("Fury", "Mountain"),
        ("Grief", "Swamp"),
        ("Solitude", "Plains"),
        ("Subtlety", "Island"),
        ("Endurance", "Forest"),
    ] {
        for board in [&[land][..], &["Lotus Petal"], &["Lotus Petal", land]] {
            let (runner, id) = non_mana_cost_board(card, &["Memnite", land], board, &[]);
            if offered_cast(&runner, id).is_some() {
                offered.push(format!("{card} beside {board:?}"));
            }
        }
    }
    // A white card is no help.
    let (runner, fury) = non_mana_cost_board("Fury", &["Doomed Traveler"], &["Black Lotus"], &[]);
    if offered_cast(&runner, fury).is_some() {
        offered.push("Fury beside Black Lotus".to_string());
    }
    assert!(offered.is_empty(), "offered: {offered:#?}");
}

/// CR 702.74a + CR 118.9: a card of the right color pays for evoke, and the source
/// stays in play.
#[test]
fn incarnations_with_a_card_to_exile_are_evoked_beside_a_sacrificed_source() {
    for (card, pitch) in [
        ("Fury", "Pyroblast"),
        ("Grief", "Duress"),
        ("Solitude", "Doomed Traveler"),
        ("Subtlety", "Force of Will"),
        ("Endurance", "Llanowar Elves"),
    ] {
        let (runner, id) = non_mana_cost_board(card, &[pitch], &["Lotus Petal"], &[]);
        let offered = offered_cast(&runner, id).unwrap_or_else(|| panic!("{card} is offered"));
        let cast = completed_cast(&runner, id, offered, &mut 200)
            .unwrap_or_else(|| panic!("{card} can be cast"));
        assert_eq!(stacked_variant(&cast, id), Some(CastingVariant::Evoke));
        assert_eq!(mana_spent(&cast, id), 0, "{card}");
        assert_eq!(zone_of(&cast, pitch), Zone::Exile, "{card}");
        assert_eq!(zone_of(&cast, "Lotus Petal"), Zone::Battlefield, "{card}");
    }
}

/// CR 601.2g-h: without a card to exile, the mana cost is still payable with the
/// sacrificed source.
#[test]
fn fury_without_a_red_card_is_cast_for_its_mana_cost() {
    let (runner, fury) = non_mana_cost_board(
        "Fury",
        &["Memnite"],
        &["Black Lotus", "Mountain", "Mountain"],
        &[],
    );
    let offered = offered_cast(&runner, fury).expect("{3}{R}{R} is payable");
    let cast = completed_cast(&runner, fury, offered, &mut 200).expect("Fury can be cast");
    assert_eq!(stacked_variant(&cast, fury), Some(CastingVariant::Normal));
    assert_eq!(mana_spent(&cast, fury), 5);
    assert_eq!(zone_of(&cast, "Black Lotus"), Zone::Graveyard);
}

/// A board where only mana made by hand pays the printed cost of `card`, and what that
/// payment must take.
struct PaidByHand {
    card: &'static str,
    hand: &'static [&'static str],
    board: &'static [&'static str],
    mana: u32,
    life: i32,
    /// The cards sacrificed or discarded for mana.
    given_up: &'static [&'static str],
}

/// CR 601.2g + CR 605.3a: the printed cost is payable here, but only with mana abilities
/// that the player activates by hand, in ways the payment check doesn't find. So the card
/// stays offered although its alternative cost is not payable. CR 601.2h: the cost is
/// paid in full.
#[test]
fn a_printed_cost_payable_only_by_hand_keeps_the_card_offered() {
    let cases = [
        PaidByHand {
            card: "Fury",
            hand: &[],
            board: &["Krark-Clan Ironworks", "Memnite", "Mountain", "Mountain"],
            mana: 5,
            life: 0,
            given_up: &["Krark-Clan Ironworks", "Memnite"],
        },
        PaidByHand {
            card: "Fury",
            hand: &["Memnite", "Duress"],
            board: &["Skirge Familiar", "Lotus Petal", "Mountain", "Mountain"],
            mana: 5,
            life: 0,
            given_up: &["Memnite", "Duress", "Lotus Petal"],
        },
        PaidByHand {
            card: "Sabin, Master Monk",
            hand: &[],
            board: &["Krark-Clan Ironworks", "Memnite", "Lotus Petal", "Mountain"],
            mana: 5,
            life: 0,
            // Any two of the three artifacts pay {4}.
            given_up: &[],
        },
        // "You may pay 2 life. Those spells cost {R} less": then two sacrificed Goblins
        // pay {2}.
        PaidByHand {
            card: "Detective's Phoenix",
            hand: &[],
            board: &[
                "Defiler of Instinct",
                "Skirk Prospector",
                "Mons's Goblin Raiders",
            ],
            mana: 2,
            life: 2,
            given_up: &["Skirk Prospector", "Mons's Goblin Raiders"],
        },
        // Mana of any type pays {R}{R}: three Forests, and Ironworks sacrificing itself.
        PaidByHand {
            card: "Fury",
            hand: &[],
            board: &[
                "Vizier of the Menagerie",
                "Krark-Clan Ironworks",
                "Forest",
                "Forest",
                "Forest",
            ],
            mana: 5,
            life: 0,
            given_up: &["Krark-Clan Ironworks"],
        },
        // Four life pays {B}{B}.
        PaidByHand {
            card: "Grief",
            hand: &[],
            board: &["K'rrik, Son of Yawgmoth", "Krark-Clan Ironworks"],
            mana: 2,
            life: 4,
            given_up: &["Krark-Clan Ironworks"],
        },
        // The Academy taps for {U}{U} only before the Petal is sacrificed.
        PaidByHand {
            card: "Sabin, Master Monk",
            hand: &[],
            board: &[
                "Tolarian Academy",
                "Lotus Petal",
                "Memnite",
                "Mountain",
                "Mountain",
            ],
            mana: 5,
            life: 0,
            given_up: &["Lotus Petal"],
        },
    ];
    for case in cases {
        let (card, board) = (case.card, case.board);
        let (runner, id) = non_mana_cost_board(card, case.hand, board, &[]);
        let life = runner.state().players[0].life;
        let offered = offered_cast(&runner, id).unwrap_or_else(|| panic!("{card}, {board:?}"));
        let cast = completed_cast(&runner, id, offered, &mut 5000)
            .unwrap_or_else(|| panic!("{card} can be cast beside {board:?}"));
        assert_eq!(
            stacked_variant(&cast, id),
            Some(CastingVariant::Normal),
            "{card}, {board:?}"
        );
        assert_eq!(mana_spent(&cast, id), case.mana, "{card}, {board:?}");
        assert_eq!(
            life - cast.state().players[0].life,
            case.life,
            "{card}, {board:?}"
        );
        for name in case.given_up {
            assert_eq!(
                zone_of(&cast, name),
                Zone::Graveyard,
                "{name} for {card}, {board:?}"
            );
        }
    }
}

/// Short names for the ways to cast Fury in the test below.
fn cost_name(variant: CastingVariant) -> &'static str {
    match variant {
        CastingVariant::Normal => "mana cost",
        CastingVariant::Evoke => "evoke",
        CastingVariant::Warp => "warp",
        CastingVariant::HandPermission { .. } => "free",
        other => panic!("unexpected {other:?}"),
    }
}

/// CR 601.2b + CR 601.2h: casting Fury beside Omniscience or Tannuk's warp asks which
/// cost to pay, or pays the only one there is. Evoke is a choice only when a card can be
/// exiled for it, and each choice can be paid.
#[test]
fn cost_menu_lists_evoke_only_with_a_card_to_exile() {
    let petal: &[&str] = &["Omniscience", "Lotus Petal"];
    // {3}{R}{R} is payable here, which doesn't make evoke payable.
    let lotus: &[&str] = &["Omniscience", "Black Lotus", "Mountain", "Mountain"];
    // Ironworks needs a choice from the player. That can keep a card offered that has only
    // its printed cost left, but never an unpayable evoke in a menu.
    let ironworks: &[&str] = &["Omniscience", "Krark-Clan Ironworks"];
    let tannuk: &[&str] = &["Tannuk, Steadfast Second", "Ancient Tomb", "Mountain"];
    // The costs to choose from, each with the mana it takes.
    let cases = [
        (petal, "Memnite", &[("free", 0)][..]),
        (lotus, "Memnite", &[("free", 0), ("mana cost", 5)]),
        (ironworks, "Memnite", &[("free", 0)]),
        (tannuk, "Memnite", &[("warp", 3)]),
        (petal, "Pyroblast", &[("evoke", 0), ("free", 0)]),
    ];
    for (board, hand, costs) in cases {
        let (mut runner, fury) = non_mana_cost_board("Fury", &[hand], board, &[]);
        let offered = offered_cast(&runner, fury).expect("Fury is offered");
        runner.act(offered).expect("the cast is accepted");
        let menu: Option<Vec<&str>> = match &runner.state().waiting_for {
            WaitingFor::CastingVariantChoice { options, .. } => Some(
                options
                    .iter()
                    .map(|option| cost_name(option.variant))
                    .collect(),
            ),
            WaitingFor::Priority { .. } => None,
            prompt => panic!("{board:?}, {hand}: unexpected {prompt:?}"),
        };
        assert_eq!(menu.is_some(), costs.len() > 1, "{board:?}, {hand}");
        let casts: Vec<(&str, Option<GameRunner>)> = match menu {
            Some(names) => names
                .into_iter()
                .enumerate()
                .map(|(index, name)| {
                    let choice = GameAction::ChooseCastingVariant { index };
                    (name, completed_cast(&runner, fury, choice, &mut 200))
                })
                .collect(),
            // The only cost was paid without asking.
            None => vec![(costs[0].0, Some(runner))],
        };
        let mut paid: Vec<(&str, u32)> = Vec::new();
        for (name, cast) in casts {
            let cast = cast.unwrap_or_else(|| panic!("{name} beside {board:?}, {hand}"));
            let variant = stacked_variant(&cast, fury).expect("Fury is on the stack");
            assert_eq!(cost_name(variant), name, "{board:?}, {hand}");
            // Only evoke exiles the card.
            let exiled = zone_of(&cast, hand) == Zone::Exile;
            assert_eq!(exiled, name == "evoke", "{board:?}, {hand}");
            paid.push((name, mana_spent(&cast, fury)));
        }
        paid.sort_unstable();
        assert_eq!(paid, costs, "{board:?}, {hand}");
    }
}

/// CR 702.152a + CR 601.2h: Sabin, Master Monk ({4}{R}, "Blitz\u{2014}{2}{R}{R}, Discard a
/// card.") with four mana can only be cast for blitz, which needs a card to discard.
#[test]
fn sabin_blitz_beside_a_sacrificed_source_needs_a_card_to_discard() {
    let board = &["Black Lotus", "Mountain"];
    let (runner, sabin) = non_mana_cost_board("Sabin, Master Monk", &[], board, &[]);
    assert_eq!(offered_cast(&runner, sabin), None);

    let (runner, sabin) = non_mana_cost_board("Sabin, Master Monk", &["Memnite"], board, &[]);
    let offered = offered_cast(&runner, sabin).expect("Memnite can be discarded");
    let cast = completed_cast(&runner, sabin, offered, &mut 200).expect("Sabin can be cast");
    assert_eq!(stacked_variant(&cast, sabin), Some(CastingVariant::Blitz));
    assert_eq!(mana_spent(&cast, sabin), 4);
    assert_eq!(zone_of(&cast, "Memnite"), Zone::Graveyard);
}

/// CR 702.103a + CR 601.2h: Detective's Phoenix ({2}{R}, "Bestow\u{2014}{R}, Collect
/// evidence 6.") with one mana can only be bestowed, which needs cards with total mana
/// value 6 in the graveyard.
#[test]
fn detectives_phoenix_bestow_beside_a_sacrificed_source_needs_evidence() {
    let board = &["Lotus Petal", "Grizzly Bears"];
    let (runner, phoenix) =
        non_mana_cost_board("Detective's Phoenix", &[], board, &["Force of Will"]);
    assert_eq!(offered_cast(&runner, phoenix), None);

    let evidence = &["Force of Will", "Pyroblast"];
    let (runner, phoenix) = non_mana_cost_board("Detective's Phoenix", &[], board, evidence);
    let offered = offered_cast(&runner, phoenix).expect("evidence 6 can be collected");
    let cast = completed_cast(&runner, phoenix, offered, &mut 200).expect("it can be bestowed");
    assert_eq!(
        stacked_variant(&cast, phoenix),
        Some(CastingVariant::Bestow)
    );
    assert_eq!(mana_spent(&cast, phoenix), 1);
    assert_eq!(zone_of(&cast, "Force of Will"), Zone::Exile);
    assert_eq!(zone_of(&cast, "Pyroblast"), Zone::Exile);
    // CR 601.2g + CR 701.59a: Petal was sacrificed for mana before evidence
    // was collected. The search may include it even though it adds zero.
    assert!(matches!(
        zone_of(&cast, "Lotus Petal"),
        Zone::Graveyard | Zone::Exile
    ));
}

// ---------------------------------------------------------------------------
// V11: Granted Warp (issue #10973). Printed cards throughout:
// - Tannuk, Steadfast Second: "Artifact cards and red creature cards in your hand
//   have warp {2}{R}."
// - Sliver Weftwinder: "Sliver cards in your hand have warp {3}."
// ---------------------------------------------------------------------------

/// P0's main phase with `grantors` in play, `card` in hand, one mana unit per
/// color letter in `pool`, and enough library cards for the turns below.
fn granted_warp_board(grantors: &[&str], card: &str, pool: &str) -> (GameRunner, ObjectId) {
    let db = load_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for grantor in grantors {
        scenario.add_real_card(P0, grantor, Zone::Battlefield, db);
    }
    let card = scenario.add_real_card(P0, card, Zone::Hand, db);
    for n in 0..8 {
        scenario.add_card_to_library_top(P0, &format!("P0 library {n}"));
        scenario.add_card_to_library_top(P1, &format!("P1 library {n}"));
    }
    let mut runner = build(scenario);
    add_colors(&mut runner, pool);
    (runner, card)
}

fn add_colors(runner: &mut GameRunner, pool: &str) {
    for letter in pool.chars() {
        let mana = match letter {
            'W' => ManaType::White,
            'U' => ManaType::Blue,
            'R' => ManaType::Red,
            other => panic!("no mana letter {other}"),
        };
        add_mana(runner, mana, 1);
    }
}

fn red_warp(generic: u32) -> Keyword {
    Keyword::Warp(cost(generic, vec![ManaCostShard::Red]))
}

/// Start the offered cast of `card` and answer the election menu with `variant`,
/// paid for `keyword` when the variant names an instance.
fn elect_offered_cast(
    runner: &mut GameRunner,
    card: ObjectId,
    variant: CastingVariant,
    keyword: Option<&Keyword>,
) {
    let offered = offered_cast(runner, card).expect("legal_actions must offer the cast");
    runner.act(offered).expect("the offered cast is accepted");
    let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the election menu, got {:?}",
            runner.state().waiting_for
        );
    };
    let index = options
        .iter()
        .position(|option| {
            option.variant == variant && option.alternative_cost_keyword.as_ref() == keyword
        })
        .unwrap_or_else(|| panic!("{variant:?} for {keyword:?} must be offered: {options:?}"));
    runner
        .act(GameAction::ChooseCastingVariant { index })
        .expect("the elected cast is accepted");
    assert_eq!(stacked_variant(runner, card), Some(variant));
}

/// Play on, attacking with nothing, until `phase` of a turn that is `turns` later.
fn advance_turns(runner: &mut GameRunner, turns: u32, phase: Phase) {
    let target = runner.state().turn_number + turns;
    for _ in 0..200 {
        if runner.state().turn_number == target && runner.state().phase == phase {
            return;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            runner.declare_attackers(&[]).expect("no attackers");
        } else {
            runner.pass_both_players();
        }
    }
    panic!("never reached {phase:?}: {:?}", runner.state().waiting_for);
}

/// The zone `card` is in once the triggers of this turn's end step have resolved.
fn zone_after_end_step(runner: &mut GameRunner, card: ObjectId) -> Zone {
    advance_turns(runner, 0, Phase::End);
    runner.advance_until_stack_empty();
    runner.state().objects[&card].zone
}

/// CR 702.185a, the issue's card pair and the whole warp cycle. Fury Sliver
/// ({5}{R}, no printed warp) under Tannuk: nothing is offered below {2}{R}; at
/// exactly {2}{R} the offered cast is accepted and pays it; the permanent, which
/// has no warp of its own, is still exiled at the next end step; and its owner may
/// cast it from exile for its mana cost once that turn has ended, to stay.
/// Vedalken Orrery ("You may cast spells as though they had flash.") makes an end
/// step a legal time to cast it, so only the turn it was exiled in is refused.
#[test]
fn fury_sliver_is_cast_for_tannuks_warp_exiled_and_recast() {
    let tannuk = &["Tannuk, Steadfast Second", "Vedalken Orrery"];
    let (runner, fury) = granted_warp_board(tannuk, "Fury Sliver", "RR");
    assert!(
        offered_cast(&runner, fury).is_none(),
        "{{R}}{{R}} is short of the granted {{2}}{{R}}"
    );
    let (runner, fury) = granted_warp_board(&[], "Fury Sliver", "RRR");
    assert!(offered_cast(&runner, fury).is_none(), "no grant, no warp");

    let (mut runner, fury) = granted_warp_board(tannuk, "Fury Sliver", "RRR");
    let variant = perform_offered_cast(&mut runner, fury);
    assert_eq!(variant, CastingVariant::Warp);
    assert_eq!(pool_total(&runner), 0, "exactly {{2}}{{R}} is spent");
    assert_eq!(runner.state().objects[&fury].zone, Zone::Battlefield);
    assert!(
        !runner.state().objects[&fury]
            .keywords
            .iter()
            .any(|k| matches!(k, Keyword::Warp(_))),
        "reach-guard: Tannuk grants warp only to cards in hand"
    );

    assert_eq!(zone_after_end_step(&mut runner, fury), Zone::Exile);
    assert_eq!(
        (runner.state().phase, runner.state().priority_player),
        (Phase::End, P0)
    );
    add_colors(&mut runner, "RRRRRR");
    assert!(
        offered_cast(&runner, fury).is_none(),
        "not castable before the current turn has ended"
    );

    // Paired positive: the same step and mana one turn later, so neither timing
    // nor payment is what refused the cast above.
    advance_turns(&mut runner, 1, Phase::End);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        (runner.state().phase, runner.state().priority_player),
        (Phase::End, P0)
    );
    add_colors(&mut runner, "RRRRRR");
    assert!(
        offered_cast(&runner, fury).is_some(),
        "castable at an end step once that turn has ended"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes into its own turn");

    advance_turns(&mut runner, 0, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    add_colors(&mut runner, "RRR");
    assert!(
        offered_cast(&runner, fury).is_none(),
        "from exile it costs its mana cost, not the granted warp cost"
    );
    add_colors(&mut runner, "RRR");
    let variant = perform_offered_cast(&mut runner, fury);
    assert_eq!(variant, CastingVariant::Normal);
    assert_eq!(pool_total(&runner), 0, "{{5}}{{R}} is spent");
    assert_eq!(
        zone_after_end_step(&mut runner, fury),
        Zone::Battlefield,
        "a cast for the mana cost stays"
    );
}

/// CR 113.2c + CR 118.9b: Mechanozoa ({4}{U}{U}, printed Warp {2}{U}) under Tannuk
/// has two warp costs. Whichever one is payable alone is offered and paid.
#[test]
fn mechanozoa_sole_payable_warp_cost_is_offered_and_paid() {
    use engine::game::casting::announced_cast_payable_by_some_option;
    let tannuk = &["Tannuk, Steadfast Second"];
    // {2}{R} is the granted cost, {2}{U} the printed one; {W}s pay only generic.
    for pool in ["RRR", "WWR", "UUU", "WWU"] {
        let (mut runner, card) = granted_warp_board(tannuk, "Mechanozoa", pool);
        assert!(
            announced_cast_payable_by_some_option(runner.state(), P0, card, None),
            "{pool}: the AI payability gate sees the payable instance"
        );
        let variant = perform_offered_cast(&mut runner, card);
        assert_eq!(variant, CastingVariant::Warp, "{pool}");
        assert_eq!(pool_total(&runner), 0, "{pool}");
        assert_eq!(
            zone_after_end_step(&mut runner, card),
            Zone::Exile,
            "{pool}"
        );
    }
    for pool in ["RR", "UU", "WWW"] {
        let (runner, card) = granted_warp_board(tannuk, "Mechanozoa", pool);
        assert!(offered_cast(&runner, card).is_none(), "{pool}");
        assert!(
            !announced_cast_payable_by_some_option(runner.state(), P0, card, None),
            "{pool}"
        );
    }
}

/// CR 601.2b: with all three costs payable each is its own election and pays its
/// own cost; only the warp casts are exiled at the end step.
#[test]
fn mechanozoa_each_cost_can_be_elected() {
    let blue_warp = Keyword::Warp(cost(2, vec![ManaCostShard::Blue]));
    let red_warp = red_warp(2);
    for (variant, keyword, left, end_zone) in [
        (CastingVariant::Normal, None, 0, Zone::Battlefield),
        (CastingVariant::Warp, Some(&blue_warp), 3, Zone::Exile),
        (CastingVariant::Warp, Some(&red_warp), 3, Zone::Exile),
    ] {
        let (mut runner, card) =
            granted_warp_board(&["Tannuk, Steadfast Second"], "Mechanozoa", "RUUUUU");
        elect_offered_cast(&mut runner, card, variant, keyword);
        assert_eq!(pool_total(&runner), left, "{variant:?} {keyword:?}");
        let red_left = runner.state().players[0]
            .mana_pool
            .units()
            .any(|unit| unit.color == ManaType::Red);
        assert!(
            !(red_left && keyword == Some(&red_warp)),
            "the granted cost spends the {{R}}"
        );
        runner.advance_until_stack_empty();
        assert_eq!(
            zone_after_end_step(&mut runner, card),
            end_zone,
            "{variant:?} {keyword:?}"
        );
    }
}

/// CR 113.2c: Cloudshredder Sliver ({R}{W}) under Tannuk and Sliver Weftwinder has
/// two granted warp costs, both above its mana cost. `Normal` pays {R}{W} and is
/// cast without warp; when it is the only payable cost, there is no menu.
#[test]
fn cloudshredder_sliver_normal_cast_pays_its_mana_cost_beside_two_grants() {
    let grantors = &["Tannuk, Steadfast Second", "Sliver Weftwinder"];
    let red_warp = red_warp(2);
    let generic_warp = Keyword::Warp(cost(3, vec![]));
    for (variant, keyword, left) in [
        (CastingVariant::Normal, None, 1),
        (CastingVariant::Warp, Some(&red_warp), 0),
        (CastingVariant::Warp, Some(&generic_warp), 0),
    ] {
        let (mut runner, card) = granted_warp_board(grantors, "Cloudshredder Sliver", "RRW");
        elect_offered_cast(&mut runner, card, variant, keyword);
        assert_eq!(pool_total(&runner), left, "{variant:?} {keyword:?}");
    }

    let (mut runner, card) = granted_warp_board(grantors, "Cloudshredder Sliver", "RW");
    let offered = offered_cast(&runner, card).expect("the mana cost is payable");
    runner.act(offered).expect("accepted");
    assert_eq!(stacked_variant(&runner, card), Some(CastingVariant::Normal));
    assert_eq!(pool_total(&runner), 0);
}

/// CR 118.9b: warp is optional, so one warp grant doesn't take the mana cost away.
/// Cloudshredder Sliver costs {R}{W}, which pays neither Tannuk's {2}{R} nor Sliver
/// Weftwinder's {3}: it is offered, cast for its mana cost, and stays.
#[test]
fn cloudshredder_sliver_is_castable_for_its_mana_cost_beside_one_grant() {
    for grantor in ["Tannuk, Steadfast Second", "Sliver Weftwinder"] {
        for pool in ["R", "RR", "WW"] {
            let (runner, card) = granted_warp_board(&[grantor], "Cloudshredder Sliver", pool);
            assert!(offered_cast(&runner, card).is_none(), "{grantor}: {pool}");
        }
        let (mut runner, card) = granted_warp_board(&[grantor], "Cloudshredder Sliver", "RW");
        assert_eq!(
            perform_offered_cast(&mut runner, card),
            CastingVariant::Normal,
            "{grantor}"
        );
        assert_eq!(pool_total(&runner), 0, "{grantor}: {{R}}{{W}} is spent");
        assert_eq!(
            zone_after_end_step(&mut runner, card),
            Zone::Battlefield,
            "{grantor}"
        );
    }
}

/// CR 601.2g-h: the offer is classified by the cost the cast pays, so Tannuk's
/// unpayable warp cost doesn't change it. With {R} in the pool and Lotus Petal in
/// play, Goblin Guide's {R} is paid from the pool, while Cloudshredder Sliver's {W}
/// has to come from the Petal.
#[test]
fn printed_cost_offer_beside_granted_warp_keeps_its_payment_mode() {
    for (card, expected) in [
        ("Goblin Guide", CastPaymentMode::Auto),
        (
            "Cloudshredder Sliver",
            CastPaymentMode::AutoExceptSacrificialMana,
        ),
    ] {
        for board in [
            &["Lotus Petal"][..],
            &["Lotus Petal", "Tannuk, Steadfast Second"],
        ] {
            let (runner, id) = granted_warp_board(board, card, "R");
            match offered_cast(&runner, id) {
                Some(GameAction::CastSpell { payment_mode, .. }) => {
                    assert_eq!(payment_mode, expected, "{card} beside {board:?}");
                }
                other => panic!("{card} beside {board:?}: offered {other:?}"),
            }
        }
    }
}

/// CR 601.2g-h + CR 721.3a: a card that only its other face can be cast for is
/// classified by that face's cost. Stormshriek Feral ({4}{R}) with Lotus Petal can be
/// cast only as Flush Out ({1}{R}): {R}{R} in the pool pays for it, {R} needs the Petal.
#[test]
fn omen_only_offer_takes_its_payment_mode_from_the_omens_cost() {
    for (pool, expected) in [
        ("RR", CastPaymentMode::Auto),
        ("R", CastPaymentMode::AutoExceptSacrificialMana),
    ] {
        let (runner, feral) = granted_warp_board(&["Lotus Petal"], "Stormshriek Feral", pool);
        match offered_cast(&runner, feral) {
            Some(GameAction::CastSpell { payment_mode, .. }) => {
                assert_eq!(payment_mode, expected, "{pool}");
            }
            other => panic!("{pool}: offered {other:?}"),
        }
    }
}

/// CR 716.3 + CR 118.9b: a creature face cast from hand elects its cost like any
/// other cast. Bonecrusher Giant's mana cost and Tannuk's warp are both {2}{R}, so
/// `Normal` must be the cast that stays and `Alternative` the one that is exiled.
#[test]
fn bonecrusher_giant_creature_face_asks_between_mana_cost_and_granted_warp() {
    use engine::types::actions::AlternativeCastDecision;
    for (choice, variant, end_zone) in [
        (
            AlternativeCastDecision::Normal,
            CastingVariant::Normal,
            Zone::Battlefield,
        ),
        (
            AlternativeCastDecision::Alternative,
            CastingVariant::Warp,
            Zone::Exile,
        ),
    ] {
        let (mut runner, giant) =
            granted_warp_board(&["Tannuk, Steadfast Second"], "Bonecrusher Giant", "RRR");
        let offered = offered_cast(&runner, giant).expect("offered");
        runner.act(offered).expect("accepted");
        runner
            .act(GameAction::ChooseAdventureFace { creature: true })
            .expect("the creature face is castable");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::AlternativeCastChoice {
                    keyword: AlternativeCastKeyword::Warp,
                    ..
                }
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseAlternativeCast { choice })
            .expect("the elected cast is accepted");
        assert_eq!(stacked_variant(&runner, giant), Some(variant));
        assert_eq!(pool_total(&runner), 0);
        runner.advance_until_stack_empty();
        assert_eq!(zone_after_end_step(&mut runner, giant), end_zone);
    }
}

/// Take the offered cast of the Adventure-family card `card` to its face prompt and
/// return the faces `legal_actions` offers there: `true` for the creature.
fn open_face_choice(runner: &mut GameRunner, card: ObjectId) -> Vec<bool> {
    let offered = offered_cast(runner, card).expect("legal_actions must offer the cast");
    runner.act(offered).expect("the offered cast is accepted");
    let mut faces: Vec<bool> = engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseAdventureFace { creature } => Some(creature),
            _ => None,
        })
        .collect();
    faces.sort_unstable();
    faces
}

fn choose_face(runner: &mut GameRunner, creature: bool) {
    runner
        .act(GameAction::ChooseAdventureFace { creature })
        .expect("the offered face is castable");
}

/// CR 716.3a + CR 601.2h: once the creature face is chosen, its cost menu holds only
/// costs that face can be cast for. Rimrock Knight ({1}{R}) under Tannuk is castable
/// for {R} as Boulder Rush (Tannuk is a legal target), which must not make the warp
/// cost {2}{R} look payable.
#[test]
fn rimrock_knight_creature_face_offers_only_costs_it_can_pay() {
    use engine::types::actions::AlternativeCastDecision;
    let tannuk = &["Tannuk, Steadfast Second"];

    let (mut runner, knight) = granted_warp_board(tannuk, "Rimrock Knight", "R");
    assert_eq!(open_face_choice(&mut runner, knight), [false]);

    let (mut runner, knight) = granted_warp_board(tannuk, "Rimrock Knight", "RR");
    assert_eq!(open_face_choice(&mut runner, knight), [false, true]);
    choose_face(&mut runner, true);
    assert_eq!(
        stacked_variant(&runner, knight),
        Some(CastingVariant::Normal),
        "the mana cost is the only payable one: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(pool_total(&runner), 0);
    runner.advance_until_stack_empty();
    assert_eq!(zone_after_end_step(&mut runner, knight), Zone::Battlefield);

    for (choice, variant, left, end_zone) in [
        (
            AlternativeCastDecision::Normal,
            CastingVariant::Normal,
            1,
            Zone::Battlefield,
        ),
        (
            AlternativeCastDecision::Alternative,
            CastingVariant::Warp,
            0,
            Zone::Exile,
        ),
    ] {
        let (mut runner, knight) = granted_warp_board(tannuk, "Rimrock Knight", "RRR");
        assert_eq!(open_face_choice(&mut runner, knight), [false, true]);
        choose_face(&mut runner, true);
        runner
            .act(GameAction::ChooseAlternativeCast { choice })
            .expect("both costs are payable");
        assert_eq!(stacked_variant(&runner, knight), Some(variant));
        assert_eq!(pool_total(&runner), left, "{variant:?}");
        runner.advance_until_stack_empty();
        assert_eq!(zone_after_end_step(&mut runner, knight), end_zone);
    }
}

/// CR 716.2a + CR 601.2f: the face prompt and the cost menu price the creature face
/// alike. Beluna Grandsquall ("Permanent spells you cast that have an Adventure cost
/// {1} less to cast.") makes Rimrock Knight cost {R} and its warp cost {1}{R}.
#[test]
fn rimrock_knight_creature_face_is_priced_as_a_card_with_an_adventure() {
    let grantors = &["Tannuk, Steadfast Second", "Beluna Grandsquall"];

    let (mut runner, knight) = granted_warp_board(grantors, "Rimrock Knight", "R");
    assert_eq!(open_face_choice(&mut runner, knight), [false, true]);
    choose_face(&mut runner, true);
    assert_eq!(
        stacked_variant(&runner, knight),
        Some(CastingVariant::Normal)
    );
    assert_eq!(pool_total(&runner), 0);

    let (mut runner, knight) = granted_warp_board(grantors, "Rimrock Knight", "RR");
    open_face_choice(&mut runner, knight);
    choose_face(&mut runner, true);
    match &runner.state().waiting_for {
        WaitingFor::AlternativeCastChoice {
            keyword: AlternativeCastKeyword::Warp,
            normal_cost,
            alternative_cost,
            ..
        } => {
            assert_eq!(*normal_cost, cost(0, vec![ManaCostShard::Red]));
            assert_eq!(*alternative_cost, Some(cost(1, vec![ManaCostShard::Red])));
        }
        other => panic!("both costs are payable, got {other:?}"),
    }
}

/// Cast `card`'s creature face for Tannuk's warp and let the end step exile it.
fn warp_creature_face_into_exile(runner: &mut GameRunner, card: ObjectId) {
    open_face_choice(runner, card);
    choose_face(runner, true);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: engine::types::actions::AlternativeCastDecision::Alternative,
            })
            .expect("warp elected");
    }
    assert_eq!(stacked_variant(runner, card), Some(CastingVariant::Warp));
    runner.advance_until_stack_empty();
    assert_eq!(zone_after_end_step(runner, card), Zone::Exile);
}

/// CR 702.185a + CR 716.3: "Its owner may cast this card after the current turn has
/// ended", as the creature or as its Adventure. Bonecrusher Giant is warped and
/// exiled, then cast as Stomp for exactly {1}{R}; the card Stomp exiles as it
/// resolves can be cast only as the creature (CR 716.3d).
#[test]
fn warped_bonecrusher_giant_is_cast_from_exile_as_stomp() {
    let (mut runner, giant) =
        granted_warp_board(&["Tannuk, Steadfast Second"], "Bonecrusher Giant", "RRR");
    warp_creature_face_into_exile(&mut runner, giant);
    add_colors(&mut runner, "RR");
    assert!(
        offered_cast(&runner, giant).is_none(),
        "Stomp is an instant, but the turn hasn't ended"
    );

    advance_turns(&mut runner, 2, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    add_colors(&mut runner, "R");
    assert!(offered_cast(&runner, giant).is_none(), "{{R}} pays neither");
    add_colors(&mut runner, "R");
    assert_eq!(open_face_choice(&mut runner, giant), [false]);
    choose_face(&mut runner, false);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));

    // CR 734.1: backing out leaves the warped card in exile, still castable.
    runner.act(GameAction::CancelCast).expect("cancelled");
    let exiled = &runner.state().objects[&giant];
    assert_eq!(
        (exiled.zone, exiled.name.as_str()),
        (Zone::Exile, "Bonecrusher Giant")
    );
    assert_eq!(open_face_choice(&mut runner, giant), [false]);
    choose_face(&mut runner, false);

    let life = runner.state().players[1].life;
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("Stomp targets the opponent");
    assert_eq!(
        stacked_variant(&runner, giant),
        Some(CastingVariant::Adventure)
    );
    assert_eq!(pool_total(&runner), 0, "{{1}}{{R}} is spent");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[1].life, life - 2);
    assert_eq!(runner.state().objects[&giant].zone, Zone::Exile);

    add_colors(&mut runner, "RR");
    assert!(
        offered_cast(&runner, giant).is_none(),
        "an Adventure's own exile doesn't allow the Adventure again"
    );
    add_colors(&mut runner, "R");
    assert_eq!(
        perform_offered_cast(&mut runner, giant),
        CastingVariant::Normal
    );
    assert_eq!(runner.state().objects[&giant].zone, Zone::Battlefield);
}

/// CR 702.185a + CR 716.3a: with {2}{R} the exiled Giant can be cast either way, and
/// the creature is cast for its mana cost, to stay. Stomp is an instant, so it is
/// also castable on the opponent's turn, when the creature is not.
#[test]
fn warped_bonecrusher_giant_offers_each_face_when_it_is_castable() {
    let (mut runner, giant) =
        granted_warp_board(&["Tannuk, Steadfast Second"], "Bonecrusher Giant", "RRR");
    warp_creature_face_into_exile(&mut runner, giant);

    advance_turns(&mut runner, 1, Phase::End);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    let mut response = GameRunner::from_state(runner.state().clone());
    add_colors(&mut response, "RRR");
    assert_eq!(open_face_choice(&mut response, giant), [false]);
    runner.act(GameAction::PassPriority).expect("P0 passes");

    advance_turns(&mut runner, 0, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    add_colors(&mut runner, "RRR");
    assert_eq!(open_face_choice(&mut runner, giant), [false, true]);
    choose_face(&mut runner, true);
    assert_eq!(
        stacked_variant(&runner, giant),
        Some(CastingVariant::Normal)
    );
    assert_eq!(pool_total(&runner), 0);
    runner.advance_until_stack_empty();
    assert_eq!(zone_after_end_step(&mut runner, giant), Zone::Battlefield);
}

/// CR 702.185a + CR 721.3: the same permission casts an omen card as its Omen.
/// Stormshriek Feral ({4}{R}) is warped and exiled, then cast as Flush Out for
/// {1}{R}, which shuffles it into its owner's library (CR 721.3d).
#[test]
fn warped_stormshriek_feral_is_cast_from_exile_as_its_omen() {
    let (mut runner, feral) =
        granted_warp_board(&["Tannuk, Steadfast Second"], "Stormshriek Feral", "RRR");
    warp_creature_face_into_exile(&mut runner, feral);
    advance_turns(&mut runner, 2, Phase::PreCombatMain);
    add_colors(&mut runner, "RR");
    assert_eq!(open_face_choice(&mut runner, feral), [false]);
    choose_face(&mut runner, false);
    assert_eq!(stacked_variant(&runner, feral), Some(CastingVariant::Omen));
    assert_eq!(pool_total(&runner), 0);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&feral].zone, Zone::Library);
}

/// CR 601.2b + CR 702.37c: Canyon Lurkers ({4}{R}, Morph) under Tannuk with {R}{R}{R}
/// can be cast for warp {2}{R} or face down for {3}; neither hides the other.
#[test]
fn canyon_lurkers_granted_warp_and_morph_are_both_offered() {
    let red_warp = red_warp(2);
    for (variant, keyword) in [
        (CastingVariant::Warp, Some(&red_warp)),
        (CastingVariant::FaceDown, None),
    ] {
        let (mut runner, card) =
            granted_warp_board(&["Tannuk, Steadfast Second"], "Canyon Lurkers", "RRR");
        elect_offered_cast(&mut runner, card, variant, keyword);
        assert_eq!(pool_total(&runner), 0);
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&card].face_down,
            variant == CastingVariant::FaceDown
        );
    }
}

/// CR 118.6a: Lotus Bloom has no mana cost, which only an alternative cost can
/// replace. Tannuk's warp does.
#[test]
fn lotus_bloom_without_a_mana_cost_is_castable_for_granted_warp() {
    let tannuk = &["Tannuk, Steadfast Second"];
    let (runner, bloom) = granted_warp_board(tannuk, "Lotus Bloom", "RR");
    assert!(offered_cast(&runner, bloom).is_none());
    let (runner, bloom) = granted_warp_board(&[], "Lotus Bloom", "RRR");
    assert!(offered_cast(&runner, bloom).is_none());

    let (mut runner, bloom) = granted_warp_board(tannuk, "Lotus Bloom", "RRR");
    assert_eq!(
        perform_offered_cast(&mut runner, bloom),
        CastingVariant::Warp
    );
    assert_eq!(pool_total(&runner), 0);
    assert_eq!(zone_after_end_step(&mut runner, bloom), Zone::Exile);
}

/// CR 702.185a on the resumed resolution path: Phyrexian Metamorph pauses on its
/// enter-as-copy choice and becomes a creature with no warp. The paid warp cost
/// still exiles it, through exactly one delayed trigger (CR 603.7a).
#[test]
fn phyrexian_metamorph_warped_as_a_copy_is_exiled_once() {
    let (mut runner, metamorph) = granted_warp_board(
        &["Tannuk, Steadfast Second", "Ornithopter"],
        "Phyrexian Metamorph",
        "RRR",
    );
    // {3}{U/P} is payable with {3} and 2 life too, so the cast asks which.
    let offered = offered_cast(&runner, metamorph).expect("offered");
    runner.act(offered).expect("accepted");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: engine::types::actions::AlternativeCastDecision::Alternative,
            })
            .expect("warp elected");
    }
    assert_eq!(
        stacked_variant(&runner, metamorph),
        Some(CastingVariant::Warp)
    );
    runner.advance_until_stack_empty();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("enter as a copy");
    }
    let ornithopter = runner
        .state()
        .objects
        .values()
        .find(|o| o.name == "Ornithopter")
        .expect("Ornithopter")
        .id;
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CopyTargetChoice { .. }
        ),
        "reach-guard: the resolution pauses, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(ornithopter)),
        })
        .expect("copy Ornithopter");
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&metamorph].name, "Ornithopter");
    assert_eq!(state.objects[&metamorph].zone, Zone::Battlefield);
    assert_eq!(
        state
            .delayed_triggers
            .iter()
            .filter(|trigger| trigger.source_id == metamorph)
            .count(),
        1,
        "one warp cast, one delayed exile"
    );
    assert_eq!(zone_after_end_step(&mut runner, metamorph), Zone::Exile);
}

/// CR 118.9a: Rishkar's Expertise casts a spell "without paying its
/// mana cost", the one alternative cost of that cast. Phyrexian Metamorph has
/// Tannuk's warp in hand, but no warp cost is paid, so it isn't exiled.
#[test]
fn metamorph_cast_free_beside_granted_warp_is_not_warped() {
    let db = load_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Tannuk, Steadfast Second", Zone::Battlefield, db);
    let expertise = scenario.add_real_card(P0, "Rishkar's Expertise", Zone::Hand, db);
    let metamorph = scenario.add_real_card(P0, "Phyrexian Metamorph", Zone::Hand, db);
    for n in 0..8 {
        scenario.add_card_to_library_top(P0, &format!("P0 library {n}"));
    }
    let mut runner = build(scenario);
    add_mana(&mut runner, ManaType::Green, 6);

    let offered = offered_cast(&runner, expertise).expect("Rishkar's Expertise is offered");
    runner.act(offered).expect("cast Rishkar's Expertise");
    runner.advance_until_stack_empty();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the free cast");
    runner
        .act(GameAction::SelectCards {
            cards: vec![metamorph],
        })
        .expect("cast Phyrexian Metamorph");

    assert_eq!(
        stacked_variant(&runner, metamorph),
        Some(CastingVariant::Normal),
        "waiting_for = {:?}",
        runner.state().waiting_for
    );
}

// ---------------------------------------------------------------------------
// V12: v0.149.0 saves of a hand card with warp, parked at the two-way cost prompt.
// Frozen (`fixtures/legacy_saves/v0_149_0.provenance`): never regenerate with a newer
// engine. Tannuk, Steadfast Second is on P0's battlefield in each.
// ---------------------------------------------------------------------------

/// Mechanozoa, five Islands and a Mountain: the warp prompt over two warp costs.
const V0149_MECHANOZOA_WARP_PROMPT: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_149_0/mechanozoa_warp_prompt_two_warps.json.gz");
/// Cloudshredder Sliver, two Mountains and a Plains: the warp prompt over one.
const V0149_CLOUDSHREDDER_WARP_PROMPT: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_149_0/cloudshredder_warp_prompt_one_warp.json.gz");
/// Reckless Bushwhacker, three Mountains, Ornithopter already cast: the surge prompt.
const V0149_BUSHWHACKER_SURGE_PROMPT: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_149_0/bushwhacker_surge_prompt_one_warp.json.gz");
/// Mechanozoa as above, warp elected, parked at its manual mana payment.
const V0149_MECHANOZOA_MANA_PAYMENT: &[u8] = include_bytes!(
    "../fixtures/legacy_saves/v0_149_0/mechanozoa_warp_mana_payment_two_warps.json.gz"
);

fn decode_save<T: serde::de::DeserializeOwned>(save: &[u8]) -> T {
    serde_json::from_reader(flate2::read::GzDecoder::new(save)).expect("decode the released save")
}

/// The prompt v0.149.0 wrote, before anything is restored.
fn saved_prompt(save: &[u8]) -> WaitingFor {
    let json: serde_json::Value = decode_save(save);
    serde_json::from_value(json["state"]["waiting_for"].clone()).expect("the saved prompt decodes")
}

/// The restore a host with a card database runs.
fn restore_save(save: &[u8]) -> GameState {
    use engine::game::printed_cards::{
        rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
    };
    let db = load_db().expect("integration fixture");
    decode_save::<PersistedGameState>(save)
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
        })
        .expect("the save restores")
}

fn hand_card(state: &GameState, name: &str) -> ObjectId {
    state
        .objects
        .values()
        .find(|obj| obj.name == name && matches!(obj.zone, Zone::Hand | Zone::Stack))
        .unwrap_or_else(|| panic!("the save holds {name}"))
        .id
}

/// CR 113.2c + CR 118.9b: every answer of a restored cost menu casts the card for
/// exactly that cost. Mechanozoa's saved prompt had one "warp" button for two warp
/// costs; Reckless Bushwhacker's surge prompt had no warp button, and its "mana
/// cost" button cast it for warp.
#[test]
fn v0_149_0_prompts_restore_to_a_cost_menu_whose_every_answer_works() {
    for (save, name, saved_keyword, expected) in [
        (
            V0149_MECHANOZOA_WARP_PROMPT,
            "Mechanozoa",
            AlternativeCastKeyword::Warp,
            vec![
                CastingVariant::Normal,
                CastingVariant::Warp,
                CastingVariant::Warp,
            ],
        ),
        (
            V0149_BUSHWHACKER_SURGE_PROMPT,
            "Reckless Bushwhacker",
            AlternativeCastKeyword::Surge,
            vec![
                CastingVariant::Normal,
                CastingVariant::Surge,
                CastingVariant::Warp,
            ],
        ),
    ] {
        assert!(
            matches!(
                saved_prompt(save),
                WaitingFor::AlternativeCastChoice { keyword, .. } if keyword == saved_keyword
            ),
            "reach-guard: {name} was saved at the two-way prompt"
        );
        let restored = restore_save(save);
        let card = hand_card(&restored, name);
        let WaitingFor::CastingVariantChoice { options, .. } = restored.waiting_for.clone() else {
            panic!("{name}: restored to {:?}", restored.waiting_for);
        };
        let variants: Vec<_> = options.iter().map(|option| option.variant).collect();
        assert_eq!(variants, expected, "{name}");
        for (index, option) in options.iter().enumerate() {
            let mut runner = GameRunner::from_state(restored.clone());
            runner
                .act(GameAction::ChooseCastingVariant { index })
                .unwrap_or_else(|error| panic!("{name} {option:?}: {error:?}"));
            assert_eq!(stacked_variant(&runner, card), Some(option.variant));
            let tapped = runner
                .state()
                .battlefield
                .iter()
                .filter(|id| runner.state().objects[id].tapped)
                .count();
            assert_eq!(
                tapped as u32,
                option.mana_cost.mana_value(),
                "{name} {option:?}: exactly its cost is paid"
            );
        }
    }
}

/// CR 118.9b: with one warp cost the saved prompt was already answerable. It comes
/// back as the same prompt, and both answers cast the card.
#[test]
fn v0_149_0_prompt_over_one_warp_cost_restores_unchanged() {
    use engine::types::actions::AlternativeCastDecision;
    let restored = restore_save(V0149_CLOUDSHREDDER_WARP_PROMPT);
    let card = hand_card(&restored, "Cloudshredder Sliver");
    assert_eq!(
        restored.waiting_for,
        saved_prompt(V0149_CLOUDSHREDDER_WARP_PROMPT)
    );
    for (choice, variant) in [
        (AlternativeCastDecision::Normal, CastingVariant::Normal),
        (AlternativeCastDecision::Alternative, CastingVariant::Warp),
    ] {
        let mut runner = GameRunner::from_state(restored.clone());
        runner
            .act(GameAction::ChooseAlternativeCast { choice })
            .expect("the answer is accepted");
        assert_eq!(stacked_variant(&runner, card), Some(variant));
    }
}

/// CR 601.2f: past the prompt the total cost is locked, so a save parked at the mana
/// payment of a warp cast finishes that cast although the card has two warp costs.
#[test]
fn v0_149_0_warp_cast_parked_at_payment_completes() {
    let restored = restore_save(V0149_MECHANOZOA_MANA_PAYMENT);
    let card = hand_card(&restored, "Mechanozoa");
    let mut runner = GameRunner::from_state(restored);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
    for _ in 0..3 {
        let selection =
            engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
                .into_iter()
                .find(|selection| selection.mana_type == ManaType::Blue)
                .expect("an Island offers its mana");
        runner
            .act(GameAction::TapLandForMana {
                selection,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the Island is tapped");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("{2}{U} is paid");
    assert_eq!(stacked_variant(&runner, card), Some(CastingVariant::Warp));
    runner.advance_until_stack_empty();
    assert_eq!(zone_after_end_step(&mut runner, card), Zone::Exile);
}
