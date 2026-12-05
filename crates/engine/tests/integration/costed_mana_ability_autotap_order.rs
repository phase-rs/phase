//! Auto-tap must make an already-selected free mana source available before
//! resolving a selected mana ability that has a mana sub-cost.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ManaChoice, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const PLUNGE_INTO_DARKNESS_ORACLE: &str = "Choose one —\n• Sacrifice any number of creatures. You gain 3 life for each creature sacrificed this way.\n• Pay any amount of life, then look at that many cards from the top of your library. Put one of those cards into your hand and exile the rest.\nEntwine {B} (Choose both if you pay the entwine cost.)";
const TWILIGHT_MIRE_ORACLE: &str = "{T}: Add {C}.\n{B/G}, {T}: Add {B}{B}, {B}{G}, or {G}{G}.";
const DARKWATER_CATACOMBS_ORACLE: &str = "{1}, {T}: Add {U}{B}.";

fn begin_plunge_cast(runner: &mut GameRunner, plunge: ObjectId) {
    let card_id = runner.state().objects[&plunge].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: plunge,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Plunge announcement must reach its mode choice");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModeChoice { .. }
    ));
}

/// CR 601.2g + CR 605.3b + CR 605.3c: the Swamp's selected mana ability resolves before
/// Twilight Mire's selected `{B/G}`-costed ability, making the Swamp's {B}
/// available for that activation and allowing the single selected mode to cast.
/// The cost is `{B}{B}` so only Mire's filter ability pays it; for `{1}{B}`
/// auto-pay uses Mire's plain `{T}: Add {C}` instead
/// (`mana_autotap_drawback_free_rows`).
#[test]
fn plunge_into_darkness_one_mode_autotaps_swamp_before_twilight_mire() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let twilight_mire = scenario
        .add_land_from_oracle(P0, "Twilight Mire", TWILIGHT_MIRE_ORACLE)
        .id();
    let plunge = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Plunge into Darkness",
            true,
            PLUNGE_INTO_DARKNESS_ORACLE,
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();

    begin_plunge_cast(&mut runner, plunge);
    let selected = runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("one-mode Plunge must cast with Swamp and Twilight Mire");

    let mana_added: Vec<(ObjectId, ManaType)> = selected
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ManaAdded {
                source_id,
                mana_type,
                ..
            } => Some((*source_id, *mana_type)),
            _ => None,
        })
        .collect();
    assert_eq!(
        mana_added,
        vec![
            (swamp, ManaType::Black),
            (twilight_mire, ManaType::Black),
            (twilight_mire, ManaType::Black),
        ],
        "the free Swamp must resolve before Twilight Mire's mana sub-cost"
    );

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(!runner.state().stack.is_empty());
    assert!(runner.state().objects[&swamp].tapped);
    assert!(runner.state().objects[&twilight_mire].tapped);
}

/// CR 601.2g + CR 605.3b + CR 605.3c: the same scheduling class also covers an Island
/// funding Darkwater Catacombs' selected `{1}`-costed mana ability for a
/// `{1}{B}` spell.
#[test]
fn darkwater_catacombs_and_island_autotap_for_one_black() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let darkwater = scenario
        .add_land_from_oracle(P0, "Darkwater Catacombs", DARKWATER_CATACOMBS_ORACLE)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Autotap Order Witness", false, "Draw a card.")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 1,
        })
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;

    let cast = runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Darkwater Catacombs plus Island must cast {1}{B}");

    let mana_added: Vec<(ObjectId, ManaType)> = cast
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ManaAdded {
                source_id,
                mana_type,
                ..
            } => Some((*source_id, *mana_type)),
            _ => None,
        })
        .collect();
    assert_eq!(
        mana_added,
        vec![
            (island, ManaType::Blue),
            (darkwater, ManaType::Blue),
            (darkwater, ManaType::Black),
        ],
        "the Island must resolve before Darkwater Catacombs' mana sub-cost"
    );

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(!runner.state().stack.is_empty());
    assert!(runner.state().objects[&island].tapped);
    assert!(runner.state().objects[&darkwater].tapped);
}

const MIRARI_ECHO_ORACLE: &str = "Creatures you control get +1/+1.\nWhenever you tap a land for mana, add one mana of any type that land produced.";
const SIMIC_CHAMBER_ORACLE: &str =
    "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {G}{U}.";

fn pool_count(runner: &GameRunner, color: ManaType) -> usize {
    runner.state().players[P0.0 as usize]
        .mana_pool
        .count_color(color)
}

/// CR 605.4a + CR 608.2d: a nested mana sub-cost auto-tap that taps a
/// multi-type land selects its echo through the ultimate mana-ability
/// root settlement (the nested path carries `resume=None` by construction, so
/// the inline pre-spend gate skips it by design). Mirari's Wake plus Simic
/// Growth Chamber ({G}{U}) plus Darkwater Catacombs ("{1}, {T}: Add {U}{B}"),
/// empty pool: activating Catacombs auto-taps the chamber for its {1}
/// sub-cost and settles that selected echo inline. Catacombs' raw {U}{B}
/// activation still owes its own, unselected production echo.
#[test]
fn nested_sub_cost_echo_settles_inline_before_catacombs_production_echo_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Mirari's Wake", MIRARI_ECHO_ORACLE);
    scenario.add_land_from_oracle(P0, "Simic Growth Chamber", SIMIC_CHAMBER_ORACLE);
    let catacombs = scenario
        .add_land_from_oracle(P0, "Darkwater Catacombs", DARKWATER_CATACOMBS_ORACLE)
        .id();
    let mut runner = scenario.build();

    let ability_index = runner.state().objects[&catacombs]
        .abilities
        .iter()
        .position(|def| matches!(*def.effect, Effect::Mana { .. }))
        .expect("Catacombs must have its mana ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: catacombs,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("funding settles inline before the raw Catacombs echo prompts");
    match &runner.state().waiting_for {
        WaitingFor::ChooseManaColor {
            player,
            choice: engine::types::game_state::ManaChoicePrompt::SingleColor { options },
            ..
        } => {
            assert_eq!(*player, P0, "P0 activates, so P0 chooses");
            assert_eq!(options.len(), 2);
            assert!(options.contains(&ManaType::Blue) && options.contains(&ManaType::Black));
        }
        other => panic!("expected a SingleColor echo choice, got {other:?}"),
    }
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        4,
        "Chamber GU plus its selected bonus minus 1, then Catacombs UB"
    );
    assert_eq!(
        pool_count(&runner, ManaType::Black),
        1,
        "Catacombs has already produced its base black before the raw echo"
    );
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .expect("answering the production echo must complete the activation");
    // Base {G}{U} plus the selected first bonus, minus {1}, plus
    // Catacombs' {U}{B} production, plus the production echo's bonus: five mana
    // with the produced colors present.
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        5,
        "base plus two bonuses minus sub-cost plus production"
    );
    assert!(
        pool_count(&runner, ManaType::Blue) >= 1,
        "Catacombs must have produced Blue"
    );
    assert!(
        pool_count(&runner, ManaType::Black) >= 1,
        "Catacombs must have produced Black"
    );
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::Priority { .. }),
        "completion returns to Priority, got {:?}",
        runner.state().waiting_for
    );
}

// ---------------------------------------------------------------------------
// One announcement-completion settlement: a triggered-mana colour choice.
// ---------------------------------------------------------------------------

const OPT_ORACLE: &str = "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";

/// CR 117.3c + CR 603.3b: the durable construction recipient, read through the
/// serialized authoritative state because the field is crate-private.
fn construction_recipient(runner: &GameRunner) -> Option<engine::types::player::PlayerId> {
    serde_json::to_value(runner.state())
        .expect("the authoritative state serializes")
        .get("pending_trigger_construction_priority_recipient")
        .and_then(serde_json::Value::as_u64)
        .map(|seat| engine::types::player::PlayerId(seat as u8))
}

fn triggered_mana_resume_is_live(runner: &GameRunner) -> bool {
    serde_json::to_value(runner.state())
        .expect("the authoritative state serializes")
        .get("pending_triggered_mana_resume")
        .is_some_and(|value| !value.is_null())
}

/// F1a (CR 605.4a + CR 608.2d + CR 117.3c): P1 (non-active) casts Opt. The
/// auto-payment taps Mirari's Wake's Simic Growth Chamber; the land's `{G}{U}`
/// plus the Wake echo's "one mana of any type that land produced" funds Opt on
/// its own, so the engine settles the echo inline and the completion-side drain
/// reaches Kaervek's targeted prompt first (the echo choice, if any, can only
/// follow). That drain installs no recipient, so the settlement must leave the
/// seat with P1. The pool assertion (L3) pins the echo's production.
#[test]
fn f1a_a_colour_choice_triggered_mana_completion_keeps_the_casters_seat() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "Mirari's Wake", Zone::Battlefield, db);
    scenario
        .add_land_from_oracle(P1, "Simic Growth Chamber", SIMIC_CHAMBER_ORACLE)
        .with_mana_cost(ManaCost::NoCost);
    let kaervek = engine::game::scenario_db::GameScenarioDbExt::add_real_card(
        &mut scenario,
        P0,
        "Kaervek the Merciless",
        engine::types::zones::Zone::Battlefield,
        db,
    );
    let opt = scenario
        .add_spell_to_hand_from_oracle(P1, "Opt", true, OPT_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();

    // CR 117.4: P0 passes, so non-active P1 has the priority window.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));

    let card_id = runner.state().objects[&opt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: opt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 announces Opt");

    // The completion-side drain opens Kaervek's targeted prompt before the
    // echo's colour choice when the base {G}{U} already funds Opt. A
    // bonus-dependent payment (or a later settlement order) pauses on the echo
    // first, so accept either order and drive it.
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseManaColor { player, .. } if player == P1 => {
                assert!(
                    triggered_mana_resume_is_live(&runner),
                    "REACH: the paused triggered-mana root owns the payment"
                );
                runner
                    .act(GameAction::ChooseManaColor {
                        choice: ManaChoice::SingleColor(ManaType::Green),
                        count: 1,
                    })
                    .expect("P1 answers the echo's colour choice");
            }
            WaitingFor::TriggerTargetSelection { player: P0, .. }
            | WaitingFor::TargetSelection { player: P0, .. } => break,
            other => {
                panic!("REACH: the completion reaches Kaervek's placement prompt, got {other:?}")
            }
        }
    }
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. }
                | WaitingFor::TargetSelection { player, .. }
                if *player == P0
        ),
        "REACH: Kaervek's target prompt is open, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        construction_recipient(&runner),
        Some(P1),
        "CR 117.3c + CR 603.3b: the caster's seat is retained across the placement prompt"
    );
    assert!(
        runner.state().stack.iter().any(|entry| {
            entry.source_id == opt && matches!(&entry.kind, StackEntryKind::Spell { .. })
        }),
        "the completed Opt is on the stack: {:?}",
        runner.state().stack
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P0 answers Kaervek's damage target");

    // A deferred echo choice can also surface after the observer prompt; drive
    // it before reading the pool.
    for _ in 0..2 {
        if matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseManaColor { player, .. } if *player == P1
        ) {
            assert!(
                triggered_mana_resume_is_live(&runner),
                "REACH: the paused triggered-mana root owns the payment"
            );
            runner
                .act(GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Green),
                    count: 1,
                })
                .expect("P1 answers the echo's colour choice");
        } else {
            break;
        }
    }

    // L3: the Chamber's {G}{U} plus the echo's {G}, minus Opt's {U}.
    assert_eq!(
        runner.state().players[P1.0 as usize].mana_pool.total(),
        2,
        "the Chamber and its echo funded Opt and left two mana"
    );
    assert!(
        runner.state().players[P1.0 as usize]
            .mana_pool
            .count_color(ManaType::Green)
            >= 1,
        "at least one {{G}} unit remains"
    );

    assert!(
        runner.state().stack.iter().any(|entry| {
            entry.source_id == kaervek
                && matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
        }),
        "KAervek's cast trigger is placed: {:?}",
        runner.state().stack
    );
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::Priority { player } if *player == P1
        ),
        "CR 117.3c: the non-active caster receives priority afterward, got {:?}",
        runner.state().waiting_for
    );
}
