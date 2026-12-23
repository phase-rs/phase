//! Mizzix's Mastery (OTC #175) — runtime pipeline coverage.
//!
//! "Exile target card that's an instant or sorcery from your graveyard. For each
//! card exiled this way, copy it, and you may cast the copy without paying its
//! mana cost. Exile Mizzix's Mastery." + "Overload {5}{R}{R}{R}".
//!
//! These drive the REAL pipeline (parser fix → `GameRunner::act` cast →
//! `ChangeZone` exile → `CastCopyOfCard` → `ChooseFromZoneChoice`) through the
//! parser-backed card (no card-data fixture needed — `from_oracle_text` parses the
//! shipped Oracle text through the same code path as production).
//!
//! Revert probes:
//!  * Reverting `try_split_copy_cast_compound` drops the ", and you may cast the
//!    copy …" tail, so no `CastCopyOfCard` is produced and the copy is never
//!    cast — the accept test's `+3 life` and the overload test's copy/life
//!    assertions flip.
//!  * Reverting the `ChangeZone{SelfRef}` overload guard promotes the self-exile
//!    to `ChangeZoneAll`, which finds nothing on the battlefield, so Mizzix's
//!    Mastery falls to the graveyard instead of exile — the overload
//!    "ends in exile" assertions flip.
//!
//! CR 707.12a per-copy optionality is covered both by declining the only normal
//! cast copy and by accepting one of two overload copies (`+3`, not `+6`).

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const MIZZIX: &str = "Exile target card that's an instant or sorcery from your graveyard. For each card exiled this way, copy it, and you may cast the copy without paying its mana cost. Exile Mizzix's Mastery.\nOverload {5}{R}{R}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";

/// A graveyard instant/sorcery whose copy has a target-free, observable effect
/// (gain a chosen life amount for the copy's controller). Gain-life avoids copy-target
/// selection so the `CastCopyOfCard` choice is the only interactive prompt.
fn add_gain_life_spell(
    scenario: &mut GameScenario,
    name: &str,
    is_instant: bool,
    amount: i32,
) -> ObjectId {
    let mut b = scenario.add_spell_to_graveyard(P0, name, is_instant);
    b.from_oracle_text(&format!("You gain {amount} life."));
    b.id()
}

fn add_mizzix(scenario: &mut GameScenario) -> ObjectId {
    let mut b = scenario.add_spell_to_hand(P0, "Mizzix's Mastery", /* is_instant */ false);
    b.from_oracle_text_with_keywords(&["Overload"], MIZZIX);
    b.id()
}

fn give_red(runner: &mut GameRunner, n: usize) {
    let dummy = ObjectId(0);
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .unwrap()
        .mana_pool;
    for _ in 0..n {
        pool.add(ManaUnit::new(ManaType::Red, dummy, false, vec![]));
    }
}

/// P0 holds priority on an empty stack in a main phase.
fn with_p0_priority(runner: &mut GameRunner) {
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
}

/// Pass priority (auto both players) until a non-priority prompt opens or the
/// stack drains to a settled priority window with an empty stack.
fn settle(runner: &mut GameRunner) {
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    // Try to advance; if nothing changes we are settled.
                    let before = runner.state().waiting_for.clone();
                    if runner.act(GameAction::PassPriority).is_err() {
                        return;
                    }
                    if runner.state().stack.is_empty() && runner.state().waiting_for == before {
                        return;
                    }
                } else if runner.act(GameAction::PassPriority).is_err() {
                    return;
                }
            }
            _ => return,
        }
    }
}

fn p0_life(runner: &GameRunner) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .life
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Option<Zone> {
    runner.state().objects.get(&id).map(|o| o.zone)
}

/// Cast Mizzix normally, declaring `target` for the "exile target card" slot, and
/// drive priority to the resolution-time copy-cast choice.
fn cast_normal_to_copy_choice(runner: &mut GameRunner, mizzix: ObjectId, target: ObjectId) {
    let card_id = runner.state().objects[&mizzix].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mizzix,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Mizzix's Mastery");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("declare the graveyard exile target");
    }
    settle(runner);
}

#[test]
fn normal_cast_accepts_and_casts_the_copy_then_self_exiles() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mizzix = add_mizzix(&mut scenario);
    let gy = add_gain_life_spell(&mut scenario, "Test Bolt", /* instant */ true, 3);
    let mut runner = scenario.build();
    with_p0_priority(&mut runner);
    let life0 = p0_life(&runner);

    cast_normal_to_copy_choice(&mut runner, mizzix, gy);

    // The exile published a tracked set; the copy-cast choice is offered.
    let cards = match runner.state().waiting_for.clone() {
        WaitingFor::ChooseFromZoneChoice { cards, up_to, .. } => {
            assert!(up_to, "CR 707.12a: casting each copy is optional");
            cards
        }
        other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
    };
    assert!(
        cards.contains(&gy),
        "the exiled instant is offered as a copy source"
    );
    // Accept: cast the copy.
    runner
        .act(GameAction::SelectCards { cards: vec![gy] })
        .expect("cast the copy");
    settle(&mut runner);

    // Observable: the copy of "You gain 3 life." resolved for P0.
    assert_eq!(
        p0_life(&runner),
        life0 + 3,
        "the cast copy must resolve and gain 3 life (revert probe: no gain)"
    );
    // The exiled source stays in exile; Mizzix's Mastery self-exiles.
    assert_eq!(
        zone_of(&runner, gy),
        Some(Zone::Exile),
        "exiled card stays exiled"
    );
    assert_eq!(
        zone_of(&runner, mizzix),
        Some(Zone::Exile),
        "Mizzix's Mastery exiles itself, not to the graveyard"
    );
}

#[test]
fn normal_cast_can_decline_its_only_copy() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mizzix = add_mizzix(&mut scenario);
    let gy = add_gain_life_spell(&mut scenario, "Test Bolt", /* instant */ true, 3);
    let mut runner = scenario.build();
    with_p0_priority(&mut runner);
    let life0 = p0_life(&runner);

    cast_normal_to_copy_choice(&mut runner, mizzix, gy);

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { up_to: true, .. }
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the only copy");
    settle(&mut runner);

    // CR 707.12a: each produced copy is independently optional. With one
    // offered copy, selecting none must leave life unchanged and must not
    // rebind the continuation to the tracked source card.
    assert_eq!(
        p0_life(&runner),
        life0,
        "declining the only copy must not cast it"
    );
    assert_eq!(zone_of(&runner, gy), Some(Zone::Exile));
    assert_eq!(zone_of(&runner, mizzix), Some(Zone::Exile));
}

#[test]
fn creature_card_in_graveyard_is_not_a_legal_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mizzix = add_mizzix(&mut scenario);
    // Only a creature card in the graveyard — not an instant or sorcery.
    let creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    // Move the creature card into the graveyard as a card (not a battlefield
    // permanent).
    move_to_graveyard(&mut runner, creature);
    with_p0_priority(&mut runner);

    let card_id = runner.state().objects[&mizzix].card_id;
    let result = runner.act(GameAction::CastSpell {
        object_id: mizzix,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });

    // "Exile target card that's an instant or sorcery" has no legal target when
    // the only graveyard card is a creature, so the (non-overload) cast is
    // rejected — and if any target-selection prompt did open, the creature must
    // never be among its legal targets.
    match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        } => {
            let slot = &target_slots[selection.current_slot];
            assert!(
                !slot.legal_targets.contains(&TargetRef::Object(creature)),
                "a creature card is not a legal exile target for Mizzix's Mastery"
            );
        }
        // No legal target: the cast is rejected outright.
        _ => {
            assert!(
                result.is_err(),
                "casting with only a creature card in the graveyard must be rejected \
                 (no legal instant/sorcery target), got {result:?}"
            );
        }
    }
    assert_ne!(
        zone_of(&runner, creature),
        Some(Zone::Exile),
        "a creature card must never be exiled by Mizzix's Mastery"
    );
}

/// Move an already-created battlefield creature object into the graveyard as a
/// plain card, so it is a graveyard card (not a permanent) for targeting tests.
fn move_to_graveyard(runner: &mut GameRunner, id: ObjectId) {
    let state = runner.state_mut();
    let Some(obj) = state.objects.get_mut(&id) else {
        panic!("move_to_graveyard: object {id:?} not found");
    };
    obj.zone = Zone::Graveyard;
    let owner = obj.owner;
    state.battlefield.retain(|&o| o != id);
    if let Some(p) = state.players.iter_mut().find(|p| p.id == owner) {
        if !p.graveyard.contains(&id) {
            p.graveyard.push_back(id);
        }
    }
}

#[test]
fn overload_exiles_and_copies_each_spell_and_mizzix_ends_in_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mizzix = add_mizzix(&mut scenario);
    let inst = add_gain_life_spell(&mut scenario, "Test Bolt", true, 3);
    let sorc = add_gain_life_spell(&mut scenario, "Test Divination", false, 5);
    // A creature card in the graveyard that overload's "each instant or sorcery"
    // must NOT touch.
    let creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    move_to_graveyard(&mut runner, creature);
    with_p0_priority(&mut runner);
    give_red(&mut runner, 8); // {5}{R}{R}{R}
    let life0 = p0_life(&runner);

    let card_id = runner.state().objects[&mizzix].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mizzix,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Mizzix's Mastery");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AlternativeCastChoice { .. }
        ),
        "overload cost must offer the alternative-cast choice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("opt into overload");
    settle(&mut runner);

    // CR 702.96a: "exile EACH instant or sorcery" — both spells are exiled.
    let cards = match runner.state().waiting_for.clone() {
        WaitingFor::ChooseFromZoneChoice { cards, .. } => cards,
        other => panic!("expected ChooseFromZoneChoice after overload exile, got {other:?}"),
    };
    assert!(
        cards.contains(&inst) && cards.contains(&sorc),
        "both the instant and sorcery must be exiled and offered as copy sources, got {cards:?}"
    );
    assert_eq!(zone_of(&runner, inst), Some(Zone::Exile));
    assert_eq!(zone_of(&runner, sorc), Some(Zone::Exile));
    // The creature card is untouched (overload only replaces "target" with "each").
    assert_eq!(
        zone_of(&runner, creature),
        Some(Zone::Graveyard),
        "a creature card must not be exiled by overloaded Mizzix's Mastery"
    );

    // CR 707.12a: per-copy independent choice — accept one copy, decline the other.
    runner
        .act(GameAction::SelectCards { cards: vec![inst] })
        .expect("cast exactly one of the two copies");
    settle(&mut runner);

    assert_eq!(
        p0_life(&runner),
        life0 + 3,
        "the selected +3 copy, rather than the declined +5 copy, was cast"
    );
    // Step 3b: the self-exile survives the overload transform.
    assert_eq!(
        zone_of(&runner, mizzix),
        Some(Zone::Exile),
        "overloaded Mizzix's Mastery must still exile ITSELF (not fall to the graveyard)"
    );
}

#[test]
fn overload_with_empty_graveyard_resolves_and_self_exiles() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mizzix = add_mizzix(&mut scenario);
    let mut runner = scenario.build();
    with_p0_priority(&mut runner);
    give_red(&mut runner, 8);

    let card_id = runner.state().objects[&mizzix].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mizzix,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Mizzix's Mastery");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            })
            .expect("opt into overload");
    }
    settle(&mut runner);

    // No instant/sorcery to exile — the spell resolves cleanly and self-exiles.
    assert_eq!(
        zone_of(&runner, mizzix),
        Some(Zone::Exile),
        "overloaded Mizzix's Mastery with an empty graveyard still exiles itself"
    );
}

const UNMOORED_EGO: &str = "Choose a card name. Search target opponent's graveyard, hand, and library for up to four cards with that name and exile them. That player shuffles, then draws a card for each card exiled from their hand this way.";

/// CR 707.12: Mizzix's Mastery casts a copy of Unmoored Ego, which pauses at
/// "Choose a card name." The engine records the cast through `finalize_cast`,
/// which populates `resolving_stack_paid_facts`. With resolving metadata
/// stripped as a legacy v0.137 save, checked restore still refuses this cast
/// copy (`legacy_resolving_spell_paid_record` rejects `(is_copy, cast_occurrence)`).
#[test]
fn legacy_duel_save_at_resolving_cast_copy_is_refused() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mizzix = add_mizzix(&mut scenario);
    let ego = scenario
        .add_spell_to_graveyard(P0, "Unmoored Ego", false)
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![
                engine::types::mana::ManaCostShard::Blue,
                engine::types::mana::ManaCostShard::Black,
            ],
            generic: 1,
        })
        .from_oracle_text(UNMOORED_EGO)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().all_card_names = std::sync::Arc::from(["Filler".to_string()]);
    with_p0_priority(&mut runner);

    cast_normal_to_copy_choice(&mut runner, mizzix, ego);
    runner
        .act(GameAction::SelectCards { cards: vec![ego] })
        .expect("cast the copy of Unmoored Ego");
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::NamedChoice { .. } => break,
            WaitingFor::TargetSelection { .. } | WaitingFor::CopyRetarget { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(engine::game::scenario::P1)),
                    })
                    .expect("the copy targets P1");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }

    let state = runner.state();
    let copy = state
        .resolving_stack_entry
        .as_ref()
        .map(|entry| entry.id)
        .expect("reach guard: a spell is paused at its card-name prompt");
    assert_ne!(copy, ego);
    assert!(
        state.objects[&copy].is_copy && state.objects[&copy].cast_occurrence.is_some(),
        "reach guard: the resolving spell is the cast copy"
    );
    let state_json = serde_json::to_value(state).expect("state serializes");
    assert!(
        state_json["resolving_stack_metadata"]["paid_facts"].is_object(),
        "finalize_cast populates the paid snapshot carried into resolving_stack_metadata"
    );

    let err = crate::support::strip_resolving_stack_metadata_as_v0137(state)
        .into_game_state()
        .expect_err("a legacy duel save at a resolving cast copy is refused");
    assert!(
        matches!(
            err,
            engine::types::game_state::PersistedRestoreError::MissingResolutionMetadata
        ),
        "expected MissingResolutionMetadata, got {err:?}"
    );
}

const SHOCK: &str = "Shock deals 2 damage to any target.";
const THRILL_OF_POSSIBILITY: &str =
    "As an additional cost to cast this spell, discard a card.\nDraw two cards.";
const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";

/// CR 608.2c + CR 608.2g + CR 707.12 (B2): Pausing on ANY casting prompt
/// returned by `initiate_resolution_election` (`TargetSelection`, `PayCost`, or
/// `CancelCast` at `PayCost`) must preserve and run Mizzix's Mastery's trailing
/// `"Exile Mizzix's Mastery"` sub_ability after the copy cast finishes.
#[test]
fn mizzixs_mastery_self_exiles_after_paused_target_and_pay_cost_copies() {
    // Part A: targeted copy (Shock) pausing at WaitingFor::TargetSelection.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mizzix = add_mizzix(&mut scenario);
        let bear1 = scenario
            .add_creature(engine::game::scenario::P1, "Grizzly Bears", 2, 2)
            .id();
        let _bear2 = scenario
            .add_creature(engine::game::scenario::P1, "Hill Giant", 3, 3)
            .id();
        let shock = scenario
            .add_spell_to_graveyard(P0, "Shock", true)
            .with_mana_cost(engine::types::mana::ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Red],
                generic: 0,
            })
            .from_oracle_text(SHOCK)
            .id();
        let mut runner = scenario.build();
        with_p0_priority(&mut runner);

        cast_normal_to_copy_choice(&mut runner, mizzix, shock);
        runner
            .act(GameAction::SelectCards { cards: vec![shock] })
            .expect("cast Shock copy");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ),
            "expected TargetSelection for Shock copy, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear1)),
            })
            .expect("target Grizzly Bears with Shock copy");
        settle(&mut runner);

        assert!(runner.state().stack.is_empty());
        assert_eq!(
            zone_of(&runner, bear1),
            Some(Zone::Graveyard),
            "Shock copy dealt 2 lethal damage to Grizzly Bears"
        );
        assert_eq!(
            zone_of(&runner, mizzix),
            Some(Zone::Exile),
            "Mizzix's Mastery must still self-exile after paused TargetSelection copy"
        );
    }

    // Part B: mandatory additional-cost copy (Thrill of Possibility) pausing at PayCost
    // when >= 2 cards are in hand (DiscardCostSelection::Prompt).
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Island", "Swamp", "Mountain"]);
        let mizzix = add_mizzix(&mut scenario);
        let forest = scenario.add_land_to_hand(P0, "Forest").id();
        let island = scenario.add_land_to_hand(P0, "Island").id();
        let thrill = scenario
            .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
            .with_mana_cost(engine::types::mana::ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text(THRILL_OF_POSSIBILITY)
            .id();
        let mut runner = scenario.build();
        with_p0_priority(&mut runner);

        cast_normal_to_copy_choice(&mut runner, mizzix, thrill);
        runner
            .act(GameAction::SelectCards {
                cards: vec![thrill],
            })
            .expect("cast Thrill copy");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
            "expected PayCost for Thrill copy, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::SelectCards {
                cards: vec![forest],
            })
            .expect("discard Forest for Thrill");
        settle(&mut runner);

        assert!(runner.state().stack.is_empty());
        assert_eq!(zone_of(&runner, forest), Some(Zone::Graveyard));
        assert_eq!(zone_of(&runner, island), Some(Zone::Hand));
        assert_eq!(runner.state().players[0].hand.len(), 3);
        assert_eq!(
            zone_of(&runner, mizzix),
            Some(Zone::Exile),
            "Mizzix's Mastery must still self-exile after paused PayCost copy"
        );
    }

    // Part C: CancelCast at Thrill's PayCost still runs "Exile Mizzix's Mastery".
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Island", "Swamp"]);
        let mizzix = add_mizzix(&mut scenario);
        let forest = scenario.add_land_to_hand(P0, "Forest").id();
        let island = scenario.add_land_to_hand(P0, "Island").id();
        let thrill = scenario
            .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
            .with_mana_cost(engine::types::mana::ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Red],
                generic: 1,
            })
            .from_oracle_text(THRILL_OF_POSSIBILITY)
            .id();
        let mut runner = scenario.build();
        with_p0_priority(&mut runner);

        cast_normal_to_copy_choice(&mut runner, mizzix, thrill);
        runner
            .act(GameAction::SelectCards {
                cards: vec![thrill],
            })
            .expect("open PayCost for Thrill");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost { .. }
        ));
        runner
            .act(GameAction::CancelCast)
            .expect("CancelCast Thrill");
        settle(&mut runner);

        assert!(runner.state().stack.is_empty());
        assert_eq!(zone_of(&runner, forest), Some(Zone::Hand));
        assert_eq!(zone_of(&runner, island), Some(Zone::Hand));
        assert!(
            !runner.state().objects.values().any(|obj| obj.is_copy),
            "cancelled Thrill copy must cease to exist"
        );
        assert_eq!(
            zone_of(&runner, mizzix),
            Some(Zone::Exile),
            "Mizzix's Mastery must still self-exile after CancelCast"
        );
    }
}

/// CR 118.9d + CR 601.2h + CR 704.5e + CR 707.12 (R2-F1): Overloaded Mizzix's
/// Mastery (unconstrained free copy cast) with 0 cards left in hand selecting
/// `[Thrill of Possibility, Opt]` rejects unpayable Thrill cleanly (zero
/// `EffectError::InvalidParam`, zero stray `is_copy` in exile, zero `SpellCast`
/// for Thrill), still casts and resolves Opt (+1 card), and exiles Mizzix's Mastery.
#[test]
fn overload_rejects_unpayable_thrill_cleanly_casts_opt_and_self_exiles() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Swamp"]);
    let mizzix = add_mizzix(&mut scenario);
    let thrill = scenario
        .add_spell_to_graveyard(P0, "Thrill of Possibility", true)
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Red],
            generic: 1,
        })
        .from_oracle_text(THRILL_OF_POSSIBILITY)
        .id();
    let opt = scenario
        .add_spell_to_graveyard(P0, "Opt", true)
        .with_mana_cost(engine::types::mana::ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Blue],
            generic: 0,
        })
        .from_oracle_text(OPT)
        .id();
    let mut runner = scenario.build();
    with_p0_priority(&mut runner);
    give_red(&mut runner, 8);

    let card_id = runner.state().objects[&mizzix].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mizzix,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Mizzix's Mastery");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ));
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("opt into overload");
    assert!(
        runner.state().players[0].hand.is_empty(),
        "reach-guard: P0 has 0 cards in hand after casting overloaded Mizzix's Mastery"
    );
    settle(&mut runner);

    let cards = match runner.state().waiting_for.clone() {
        WaitingFor::ChooseFromZoneChoice { cards, .. } => cards,
        other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
    };
    assert!(cards.contains(&thrill) && cards.contains(&opt));

    let res = runner
        .act(GameAction::SelectCards {
            cards: vec![thrill, opt],
        })
        .expect(
            "selecting [Thrill, Opt] with 0 cards in hand must reject Thrill cleanly and cast Opt",
        );
    assert!(
        !res.events.iter().any(|e| matches!(
            e,
            engine::types::events::GameEvent::SpellCast { object_id, .. }
                if runner.state().objects.get(object_id).is_some_and(|o| o.name == "Thrill of Possibility")
        )),
        "unpayable Thrill of Possibility must not emit SpellCast"
    );
    assert!(
        !runner
            .state()
            .objects
            .values()
            .any(|obj| obj.is_copy && obj.zone == Zone::Exile),
        "rejected Thrill copy must cease rather than linger in exile"
    );

    // Resolve Opt (including its Scry 1 prompt) and settle to empty stack & Priority.
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ScryChoice { cards, .. } => {
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("keep scried card on top");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt while resolving Opt copy: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.state().players[0].hand.len(),
        1,
        "Opt copy resolved and drew 1 card"
    );
    assert_eq!(
        zone_of(&runner, mizzix),
        Some(Zone::Exile),
        "overloaded Mizzix's Mastery must end in exile"
    );
}
