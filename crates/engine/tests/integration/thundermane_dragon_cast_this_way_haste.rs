//! Thundermane Dragon — the top-of-library cast permission's "this way" gains
//! rider with a stated duration.
//!
//! Verbatim Oracle text (Scryfall / MTGJSON 5.3.0+20261201):
//! "Flying
//! You may look at the top card of your library any time.
//! You may cast creature spells with power 4 or greater from the top of your
//! library. If you cast a creature spell this way, it gains haste until end of
//! turn."
//!
//! Bolas's Citadel (multi-authority fixture, verbatim):
//! "You may look at the top card of your library any time.
//! You may play lands and cast spells from the top of your library. If you cast
//! a spell this way, pay life equal to its mana value rather than pay its mana
//! cost.
//! {T}, Sacrifice ten nonland permanents: Each opponent loses 10 life."
//!
//! CR 611.3d — a static ability that permits a permanent spell's cast and grants
//! it an ability that functions on the battlefield: the ability lasts as long as
//! the effect states, an exception to CR 611.3a–b (locked to the object, not
//! ended by the source leaving). CR 400.7b — the grant continues to apply to the
//! permanent the spell becomes. CR 514.2 — "until end of turn" effects end in
//! the cleanup step. CR 400.7 — the permanent that changes zones is a new object
//! without the grant. CR 400.7h — only a spell cast "this way" (through this
//! permission) gets the rider. CR 118.9 — Citadel's life payment is an
//! alternative cost, so the permission actually used is observable as the
//! payment.
//!
//! Ashnod's Altar (verbatim): "Sacrifice a creature: Add {C}{C}." — a mana
//! ability, so Thundermane can leave mid-payment (CR 601.2g) or afterward.
//!
//! Cloudshift (verbatim): "Exile target creature you control, then return that
//! card to the battlefield under your control." — the zone change that makes
//! the hasty permanent a new object (CR 400.7).
//!
//! The library and hand creatures are textless vanilla bodies named after
//! the printed vanilla creature Craw Wurm (6/4, {4}{G}{G});
//! the behaviour under test is entirely the verbatim Oracle text above.

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const THUNDERMANE: &str = "Flying\nYou may look at the top card of your library any time.\nYou may cast creature spells with power 4 or greater from the top of your library. If you cast a creature spell this way, it gains haste until end of turn.";

const ASHNODS_ALTAR: &str = "Sacrifice a creature: Add {C}{C}.";

const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";

const BOLAS_CITADEL: &str = "You may look at the top card of your library any time.\nYou may play lands and cast spells from the top of your library. If you cast a spell this way, pay life equal to its mana value rather than pay its mana cost.\n{T}, Sacrifice ten nonland permanents: Each opponent loses 10 life.";

/// Craw Wurm's printed cost, {4}{G}{G} (mana value 6).
fn craw_wurm_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        generic: 4,
    }
}

/// `count` green units.
fn green(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
        .collect()
}

/// Six green units — exactly Craw Wurm's {4}{G}{G}.
fn six_green() -> Vec<ManaUnit> {
    green(6)
}

fn add_thundermane(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Thundermane Dragon", 4, 4, THUNDERMANE)
        .id()
}

fn add_citadel(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Bolas's Citadel", BOLAS_CITADEL)
        .id()
}

fn add_craw_wurm_to_library_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Craw Wurm", 6, 4)
        .with_mana_cost(craw_wurm_cost())
        .id()
}

/// Thundermane Dragon on P0's battlefield, Craw Wurm on top of P0's library,
/// six green mana in the pool, P0's precombat main phase.
fn build_thundermane_runner() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let thundermane = add_thundermane(&mut scenario);
    let top = add_craw_wurm_to_library_top(&mut scenario);
    scenario.with_mana_pool(P0, six_green());
    (scenario.build(), thundermane, top)
}

fn add_altar(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Ashnod's Altar", ASHNODS_ALTAR)
        .id()
}

/// Sacrifice `creature` to Ashnod's Altar through the public activation path.
fn sacrifice_to_altar(runner: &mut GameRunner, altar: ObjectId, creature: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Ashnod's Altar is activatable");
    runner
        .act(GameAction::SelectCards {
            cards: vec![creature],
        })
        .expect("sacrificing the creature to the Altar is legal");
    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Graveyard,
        "reach guard: the sacrificed creature is in the graveyard"
    );
}

fn has_haste(runner: &GameRunner, id: ObjectId) -> bool {
    object_has_effective_keyword_kind(runner.state(), id, KeywordKind::Haste)
}

fn spell_cast_event_for(events: &[GameEvent], id: ObjectId) -> bool {
    events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == id))
}

/// Cast `top` through the production cast pipeline and resolve it; asserts
/// the completion boundary (cast event, battlefield, empty stack, priority).
fn cast_and_resolve(runner: &mut GameRunner, spell: ObjectId) {
    let outcome = runner.cast(spell).resolve();
    assert!(
        spell_cast_event_for(outcome.events(), spell),
        "reach guard: the spell must be cast, events {:?}",
        outcome.events()
    );
    assert_eq!(
        outcome.zone_of(spell),
        Zone::Battlefield,
        "the creature spell must resolve onto the battlefield"
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the cast must complete back to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority through the production turn structure until the next turn
/// begins (CR 500.1), declaring no attackers or blockers.
fn drive_to_next_turn(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..128 {
        if runner.state().turn_number > start {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                if runner.declare_attackers(&[]).is_err() {
                    runner.pass_both_players();
                }
            }
            WaitingFor::DeclareBlockers { .. } => {
                if runner.declare_blockers(&[]).is_err() {
                    runner.pass_both_players();
                }
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            _ => runner.pass_both_players(),
        }
    }
    panic!(
        "never reached the next turn; stuck in {:?} at {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

/// V1 — CR 400.7b + CR 611.3d + CR 702.10a: the creature cast from the top of
/// the library through Thundermane's permission has haste on the battlefield.
/// Reverting the static-route rider (or its latch/install) leaves it without
/// haste.
#[test]
fn creature_cast_from_top_gains_haste() {
    let (mut runner, _thundermane, top) = build_thundermane_runner();
    assert!(
        !has_haste(&runner, top),
        "the library card has no haste before the cast"
    );
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "the creature cast this way must have haste"
    );
}

/// V2 — CR 514.2 + CR 611.3d: the haste lasts until end of turn — it is gone
/// once this turn's cleanup step has passed. A permanent install of the rider
/// would keep it.
#[test]
fn haste_ends_at_cleanup() {
    let (mut runner, _thundermane, top) = build_thundermane_runner();
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "reach guard: haste is present this turn"
    );
    drive_to_next_turn(&mut runner);
    assert_eq!(
        runner.state().objects.get(&top).map(|obj| obj.zone),
        Some(Zone::Battlefield),
        "reach guard: the creature is still on the battlefield"
    );
    assert!(
        !has_haste(&runner, top),
        "the until-end-of-turn haste must end in the cleanup step"
    );
}

/// V3 — CR 611.3d (exception to CR 611.3b): the granted haste does not end when
/// Thundermane Dragon leaves the battlefield after the creature has resolved.
#[test]
fn haste_survives_thundermane_leaving() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let thundermane = add_thundermane(&mut scenario);
    let altar = add_altar(&mut scenario);
    let top = add_craw_wurm_to_library_top(&mut scenario);
    scenario.with_mana_pool(P0, six_green());
    let mut runner = scenario.build();
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "reach guard: haste is present before Thundermane leaves"
    );
    sacrifice_to_altar(&mut runner, altar, thundermane);
    assert!(
        has_haste(&runner, top),
        "the haste is locked to the cast creature and survives its source leaving"
    );
}

/// V3b — CR 601.2g + CR 611.3d: the rider is fixed when the cast is
/// announced through Thundermane's permission. Sacrificing Thundermane to
/// Ashnod's Altar for mana while paying Craw Wurm's cost does not take the
/// haste away: the permission's source need not stay on the battlefield
/// until the cast finishes.
#[test]
fn haste_survives_thundermane_sacrificed_mid_payment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let thundermane = add_thundermane(&mut scenario);
    let altar = add_altar(&mut scenario);
    let top = add_craw_wurm_to_library_top(&mut scenario);
    // Four green plus the Altar's {C}{C} pays {4}{G}{G} exactly.
    scenario.with_mana_pool(P0, green(4));
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&top].card_id;
    let waiting = runner
        .act(GameAction::CastSpell {
            object_id: top,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("casting the top card through Thundermane starts")
        .waiting_for;
    assert!(
        matches!(waiting, WaitingFor::ManaPayment { .. }),
        "reach guard: the cast waits for mana payment, got {waiting:?}"
    );
    sacrifice_to_altar(&mut runner, altar, thundermane);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach guard: still paying after the Altar, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::PassPriority)
        .expect("committing the payment completes the cast");
    assert_eq!(
        runner.state().objects[&top].zone,
        Zone::Stack,
        "reach guard: Craw Wurm is cast, waiting for {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "reach guard: the full {{4}}{{G}}{{G}} was paid"
    );
    runner.resolve_top();
    assert_eq!(runner.state().objects[&top].zone, Zone::Battlefield);
    assert!(
        has_haste(&runner, top),
        "the rider latched at announcement survives Thundermane being sacrificed mid-payment"
    );
}

/// V4 — CR 400.7h: only a spell cast "this way" gets the rider. The same
/// creature cast from hand with Thundermane on the battlefield has no haste.
#[test]
fn hand_cast_gains_no_haste() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_thundermane(&mut scenario);
    let from_hand = scenario
        .add_creature_to_hand(P0, "Craw Wurm", 6, 4)
        .with_mana_cost(craw_wurm_cost())
        .id();
    scenario.with_mana_pool(P0, six_green());
    let mut runner = scenario.build();
    cast_and_resolve(&mut runner, from_hand);
    assert!(
        !has_haste(&runner, from_hand),
        "a creature cast from hand is not cast this way and gains no haste"
    );
}

/// V5 — CR 400.7h + CR 118.9 + CR 601.2b: with Thundermane Dragon and Bolas's
/// Citadel both admitting the same top card, the caster announces which
/// permission the cast uses, and the rider follows that permission. Citadel's
/// alternative cost makes the used permission observable: Citadel's cast pays
/// Craw Wurm's mana value in life (mana unspent) and has no haste;
/// Thundermane's pays {4}{G}{G} (life unchanged) and has haste. Each
/// permission is elected on both battlefield orders.
#[test]
fn rider_follows_the_permission_used() {
    for thundermane_first in [true, false] {
        for elect_thundermane in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let (thundermane, citadel) = if thundermane_first {
                let thundermane = add_thundermane(&mut scenario);
                (thundermane, add_citadel(&mut scenario))
            } else {
                let citadel = add_citadel(&mut scenario);
                (add_thundermane(&mut scenario), citadel)
            };
            let top = add_craw_wurm_to_library_top(&mut scenario);
            scenario.with_mana_pool(P0, six_green());
            scenario.with_life(P0, 20);
            let mut runner = scenario.build();
            let elected = if elect_thundermane {
                thundermane
            } else {
                citadel
            };
            let context = format!(
                "thundermane_first = {thundermane_first}, elect_thundermane = {elect_thundermane}"
            );

            let commit = runner.cast(top).library_permission(elected).commit();
            let announced = commit
                .selected_casting_variant()
                .and_then(|option| option.library_permission.as_ref())
                .map(|latch| latch.source);
            assert_eq!(
                announced,
                Some(elected),
                "reach guard ({context}): the cast is announced under the elected permission"
            );
            let outcome = commit.resolve();
            assert!(
                spell_cast_event_for(outcome.events(), top),
                "reach guard ({context}): the top card must be cast"
            );
            assert_eq!(outcome.zone_of(top), Zone::Battlefield, "{context}");
            assert!(runner.state().stack.is_empty(), "{context}");
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "{context}"
            );

            let life = runner.life(P0);
            let pool = outcome.mana_pool_total(P0);
            if elect_thundermane {
                assert_eq!(
                    (life, pool),
                    (20, 0),
                    "Thundermane's cast pays {{4}}{{G}}{{G}} ({context})"
                );
                assert!(
                    has_haste(&runner, top),
                    "a creature cast through Thundermane gains haste ({context})"
                );
            } else {
                assert_eq!(
                    (life, pool),
                    (14, 6),
                    "Citadel's cast pays 6 life rather than its mana cost ({context})"
                );
                assert!(
                    !has_haste(&runner, top),
                    "a creature cast through Citadel gains no haste ({context})"
                );
            }
        }
    }
}

/// V5b — CR 400.7h + CR 118.9: Thundermane Dragon entered first, but with no
/// mana only Bolas's Citadel's life payment is payable, so the cast uses
/// Citadel's permission and gains no haste. A rider read from the first
/// matching permission instead of the one used would grant haste here.
#[test]
fn unpayable_thundermane_permission_lends_no_rider_to_citadel() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_thundermane(&mut scenario);
    add_citadel(&mut scenario);
    let top = add_craw_wurm_to_library_top(&mut scenario);
    scenario.with_life(P0, 20);
    let mut runner = scenario.build();

    cast_and_resolve(&mut runner, top);
    assert_eq!(
        runner.life(P0),
        14,
        "reach guard: the cast paid Craw Wurm's mana value in life through Citadel"
    );
    assert!(
        !has_haste(&runner, top),
        "a creature cast through Citadel gains no haste from Thundermane"
    );
}

/// V12 — CR 400.7: the hasty permanent that leaves the battlefield and returns
/// is a new object without the granted haste. Cloudshift blinks it through the
/// production resolution path.
#[test]
fn new_object_after_zone_change_has_no_haste() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_thundermane(&mut scenario);
    let top = add_craw_wurm_to_library_top(&mut scenario);
    // Cloudshift's printed {W} is waived so the six green pay Craw Wurm alone;
    // the cost is not under test.
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.with_mana_pool(P0, six_green());
    let mut runner = scenario.build();
    cast_and_resolve(&mut runner, top);
    assert!(
        has_haste(&runner, top),
        "reach guard: haste is present before the blink"
    );
    let incarnation = runner.state().objects[&top].incarnation;

    runner.cast(cloudshift).target_object(top).resolve();
    while !runner.state().stack.is_empty() {
        runner
            .act(GameAction::PassPriority)
            .expect("priority pass must advance resolution");
    }

    assert_eq!(
        runner.state().objects[&top].zone,
        Zone::Battlefield,
        "reach guard: Cloudshift returned the creature to the battlefield"
    );
    assert_ne!(
        runner.state().objects[&top].incarnation,
        incarnation,
        "reach guard: the returned permanent is a new object"
    );
    assert!(
        !has_haste(&runner, top),
        "the returned permanent is a new object without the granted haste"
    );
}
