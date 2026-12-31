//! CR 101.2 + CR 109.2 + CR 109.5 + CR 307.5 + CR 506.1 + CR 506.6 + CR 601.3 +
//! CR 602.5 + CR 603.2a + CR 605.1a + CR 605.3a + CR 606.2 + CR 606.3 +
//! CR 702.29a + CR 702.49a + CR 702.102b + CR 702.122a + CR 702.171a +
//! CR 702.184a + CR 709.4a + CR 709.4d:
//! Production-pipeline integration tests for the temporal-prefix cast+activate
//! prohibition class:
//! - **Yuriko, Blade of the Mighty** (`DuringCombat`, `AllPlayers`, `ManaAbilities`)
//! - **Hand to Hand** (`DuringCombat`, `AllPlayers`, `affected: Instant`, `ManaAbilities`)
//! - **Grand Abolisher** (`DuringYourTurn`, `Opponents`, activate `affected: Artifact|Creature|Enchantment` in `Zone::Battlefield`, `None`)
//! - **Myrel, Shield of Argive** (same prohibition + Soldier token attack trigger)
//!
//! Every test card uses verbatim MTGJSON / Scryfall Oracle text.

use engine::game::object_reads::Reader;
use std::sync::Arc;

use engine::ai_support::legal_actions;
use engine::game::combat::{AttackTarget, AttackerInfo, CombatState};
use engine::game::engine::{
    keyword_priority_preflight_for_tests, EngineError, KeywordPriorityPreflightCounts,
    PriorityPreflightSummary,
};
use engine::game::keywords::has_keyword;
use engine::game::layers::evaluate_layers;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::planeswalker::can_activate_loyalty_ability;
use engine::game::public_state::{finalize_public_state, mark_public_state_from_events};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::create_object;
use engine::types::ability::{
    AbilityBlockKind, AbilityCost, AbilityTag, ChosenAttribute, StaticDefinition, TargetFilter,
    TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, CastingVariantFace, WaitingFor,
};
use engine::types::game_state_kinds::CastingVariant;
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{
    ManaColor, ManaCost, ManaCostShard, ManaPipId, ManaSourceSelection, ManaType, ManaUnit,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{
    ActivationExemption, CastingProhibitionCondition, ProhibitionScope, StaticMode,
};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

// ---------------------------------------------------------------------------
// Verbatim Oracle text constants (verified against pinned MTGJSON AtomicCards.json)
// ---------------------------------------------------------------------------

const YURIKO_ORACLE: &str = "During combat, players can't cast spells or activate abilities that aren't mana abilities.\nWhenever a creature you control attacks a player alone, it gains double strike until end of turn.";
const HAND_TO_HAND_ORACLE: &str =
    "During combat, players can't cast instant spells or activate abilities that aren't mana abilities.";
const GRAND_ABOLISHER_ORACLE: &str =
    "During your turn, your opponents can't cast spells or activate abilities of artifacts, creatures, or enchantments.";
const MYREL_ORACLE: &str = "During your turn, your opponents can't cast spells or activate abilities of artifacts, creatures, or enchantments.\nWhenever Myrel attacks, create X 1/1 colorless Soldier artifact creature tokens, where X is the number of Soldiers you control.";

const LIGHTNING_BOLT_ORACLE: &str = "Lightning Bolt deals 3 damage to any target.";
const BRIARHORN_ORACLE: &str = "Flash\nWhen this creature enters, target creature gets +3/+3 until end of turn.\nEvoke {1}{G} (You may cast this spell for its evoke cost. If you do, it's sacrificed when it enters.)";
const PRODIGAL_SORCERER_ORACLE: &str = "{T}: This creature deals 1 damage to any target.";
const MIKOKORO_ORACLE: &str = "{T}: Add {C}.\n{2}, {T}: Each player draws a card.";
const LLANOWAR_ELVES_ORACLE: &str = "{T}: Add {G}.";
const SOL_RING_ORACLE: &str = "{T}: Add {C}{C}.";
const GREED_ORACLE: &str = "{B}, Pay 2 life: Draw a card.";
const SEAT_OF_THE_SYNOD_ORACLE: &str = "{T}: Add {U}.";
const STREET_WRAITH_ORACLE: &str = "Swampwalk (This creature can't be blocked as long as defending player controls a Swamp.)\nCycling\u{2014}Pay 2 life. (Pay 2 life, Discard this card: Draw a card.)";
const REASSEMBLING_SKELETON_ORACLE: &str =
    "{1}{B}: Return this card from your graveyard to the battlefield tapped.";
const MISTBLADE_SHINOBI_ORACLE: &str = "Ninjutsu {U} ({U}, Return an unblocked attacker you control to hand: Put this card onto the battlefield from your hand tapped and attacking.)\nWhenever this creature deals combat damage to a player, you may return target creature that player controls to its owner's hand.";
const SMUGGLERS_COPTER_ORACLE: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";
const TEFERI_MASTER_OF_TIME_ORACLE: &str = "You may activate loyalty abilities of Teferi on any player's turn any time you could cast an instant.\n+1: Draw a card, then discard a card.\n\u{2212}3: Target creature you don't control phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)\n\u{2212}10: Take two extra turns after this one.";
const MYCOSYNTH_LATTICE_ORACLE: &str = "All permanents are artifacts in addition to their other types.\nAll cards that aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though it were mana of any color.";
const ACT_OF_TREASON_ORACLE: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

// ---------------------------------------------------------------------------
// Shared scenario helpers
// ---------------------------------------------------------------------------

fn mana_unit(color: ManaType) -> ManaUnit {
    ManaUnit {
        color,
        source_id: ObjectId(0),
        pip_id: ManaPipId(0),
        supertype: None,
        source_could_produce_two_or_more_colors: false,
        restrictions: Vec::new(),
        grants: vec![],
        expiry: None,
    }
}

fn fill_rich_mana(runner: &mut GameRunner, player: PlayerId) {
    let pool = &mut runner.state_mut().players[player.0 as usize].mana_pool;
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        pool.add(mana_unit(color));
    }
}

fn set_priority_window(
    runner: &mut GameRunner,
    active: PlayerId,
    phase: Phase,
    priority: PlayerId,
) {
    let state = runner.state_mut();
    state.active_player = active;
    state.phase = phase;
    state.priority_player = priority;
    state.waiting_for = WaitingFor::Priority { player: priority };
    evaluate_layers(state);
}

fn cast_action(runner: &GameRunner, object_id: ObjectId) -> GameAction {
    let card_id = runner.state().objects[&object_id].card_id;
    GameAction::CastSpell {
        object_id,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn find_mana_selection(
    runner: &GameRunner,
    player: PlayerId,
    land_id: ObjectId,
) -> Option<ManaSourceSelection> {
    activatable_mana_source_selections(runner.state(), player)
        .into_iter()
        .find(|sel| sel.source.object_id == land_id)
}

fn resolve_all(runner: &mut GameRunner) {
    let mut guard = 0;
    while !runner.state().stack.is_empty() {
        guard += 1;
        assert!(
            guard < 32,
            "resolve_all stalled with stack={:?}, waiting_for={:?}",
            runner.state().stack.len(),
            runner.state().waiting_for
        );
        runner.resolve_top();
    }
}

fn try_cast_normal(
    runner: &mut GameRunner,
    object_id: ObjectId,
) -> Result<(), engine::game::engine::EngineError> {
    runner.act(cast_action(runner, object_id))?;
    if matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ) {
        runner.act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Normal,
        })?;
    } else if let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for {
        let normal_idx = options
            .iter()
            .position(|o| o.variant == CastingVariant::Normal)
            .expect("normal cast option");
        runner.act(GameAction::ChooseCastingVariant { index: normal_idx })?;
    }
    Ok(())
}

fn activate_action(source_id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn has_cast_offer(runner: &GameRunner, object_id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id: id, .. } if *id == object_id))
}

fn has_activate_offer(runner: &GameRunner, source_id: ObjectId, ability_index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|a| {
        matches!(
            a,
            GameAction::ActivateAbility {
                source_id: sid,
                ability_index: idx,
                ..
            } if *sid == source_id && *idx == ability_index
        )
    })
}

fn blocked_summary(
    runner: &GameRunner,
    id: ObjectId,
) -> Vec<(usize, Vec<ObjectId>, AbilityBlockKind)> {
    runner.state().objects[&id]
        .blocked_abilities
        .iter()
        .map(|entry| {
            (
                entry.ability_index,
                entry.reason.sources.clone(),
                entry.reason.kind,
            )
        })
        .collect()
}

fn add_yuriko(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(
        controller,
        "Yuriko, Blade of the Mighty",
        2,
        3,
        YURIKO_ORACLE,
    )
    .with_subtypes(vec!["Human", "Samurai"])
    .id()
}

fn add_hand_to_hand(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_enchantment_from_oracle(controller, "Hand to Hand", HAND_TO_HAND_ORACLE)
        .id()
}

fn add_grand_abolisher(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(controller, "Grand Abolisher", 2, 2, GRAND_ABOLISHER_ORACLE)
        .with_subtypes(vec!["Human", "Cleric"])
        .id()
}

fn add_myrel(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(controller, "Myrel, Shield of Argive", 3, 4, MYREL_ORACLE)
        .with_subtypes(vec!["Human", "Soldier"])
        .id()
}

fn add_bolt(s: &mut GameScenario, owner: PlayerId) -> ObjectId {
    s.add_spell_to_hand_from_oracle(owner, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id()
}

fn add_briarhorn(s: &mut GameScenario, owner: PlayerId) -> ObjectId {
    let mut b = s.add_creature_to_hand(owner, "Briarhorn", 3, 3);
    b.from_oracle_text_with_keywords(&["Flash", "Evoke"], BRIARHORN_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 3,
        });
    b.id()
}

fn add_prodigal_sorcerer(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(
        controller,
        "Prodigal Sorcerer",
        1,
        1,
        PRODIGAL_SORCERER_ORACLE,
    )
    .id()
}

fn add_mikokoro(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_land_from_oracle(controller, "Mikokoro, Center of the Sea", MIKOKORO_ORACLE)
        .id()
}

fn add_llanowar_elves(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(controller, "Llanowar Elves", 1, 1, LLANOWAR_ELVES_ORACLE)
        .id()
}

fn add_sol_ring(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_artifact_from_oracle(controller, "Sol Ring", SOL_RING_ORACLE)
        .id()
}

fn add_greed(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    s.add_enchantment_from_oracle(controller, "Greed", GREED_ORACLE)
        .id()
}

fn add_seat_of_the_synod(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    let mut b = s.add_land_from_oracle(controller, "Seat of the Synod", SEAT_OF_THE_SYNOD_ORACLE);
    b.as_artifact_land();
    b.id()
}

fn clear_summoning_sickness(runner: &mut GameRunner, ids: &[ObjectId]) {
    let state = runner.state_mut();
    for &id in ids {
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.entered_battlefield_turn = Some(0);
        }
    }
}

fn untap_all(runner: &mut GameRunner, ids: &[ObjectId]) {
    let state = runner.state_mut();
    for &id in ids {
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.tapped = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Row V2: Yuriko blocks all spells & non-mana abilities during combat ONLY
// ---------------------------------------------------------------------------

#[test]
fn v2_yuriko_blocks_all_spells_and_non_mana_abilities_during_combat_only() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::DeclareAttackers);
    s.with_library_top(P0, &["Plains", "Plains", "Plains"]);
    s.with_library_top(P1, &["Plains", "Plains", "Plains"]);

    let _yuriko = add_yuriko(&mut s, P0);
    let p0_bolt = add_bolt(&mut s, P0);
    let p0_briarhorn = add_briarhorn(&mut s, P0);
    let p0_sorcerer = add_prodigal_sorcerer(&mut s, P0);
    let p0_mikokoro = add_mikokoro(&mut s, P0);

    let p1_bolt = add_bolt(&mut s, P1);
    let p1_briarhorn = add_briarhorn(&mut s, P1);
    let p1_sorcerer = add_prodigal_sorcerer(&mut s, P1);
    let p1_mikokoro = add_mikokoro(&mut s, P1);

    let mut runner = s.build();
    runner.state_mut().turn_number = 2;
    clear_summoning_sickness(&mut runner, &[p0_sorcerer, p1_sorcerer]);
    fill_rich_mana(&mut runner, P0);
    fill_rich_mana(&mut runner, P1);

    // During combat (DeclareAttackers): P0 (Yuriko's own controller) is blocked too (AllPlayers).
    set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P0);
    assert!(runner.act(cast_action(&runner, p0_bolt)).is_err());
    assert!(!has_cast_offer(&runner, p0_bolt));
    assert!(!has_cast_offer(&runner, p0_briarhorn));
    assert!(try_cast_normal(&mut runner, p0_briarhorn).is_err());
    set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P0);
    assert!(runner.act(activate_action(p0_sorcerer, 0)).is_err());
    assert!(!has_activate_offer(&runner, p0_sorcerer, 0));
    assert!(runner.act(activate_action(p0_mikokoro, 1)).is_err());
    assert!(!has_activate_offer(&runner, p0_mikokoro, 1));

    // During combat: P1 is equally blocked.
    set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P1);
    assert!(runner.act(cast_action(&runner, p1_bolt)).is_err());
    assert!(!has_cast_offer(&runner, p1_bolt));
    assert!(!has_cast_offer(&runner, p1_briarhorn));
    assert!(try_cast_normal(&mut runner, p1_briarhorn).is_err());
    set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P1);
    assert!(runner.act(activate_action(p1_sorcerer, 0)).is_err());
    assert!(!has_activate_offer(&runner, p1_sorcerer, 0));
    assert!(runner.act(activate_action(p1_mikokoro, 1)).is_err());
    assert!(!has_activate_offer(&runner, p1_mikokoro, 1));

    // Paired positive reach-guard: in PreCombatMain with Yuriko STILL on battlefield,
    // P0 can cast Lightning Bolt, cast Briarhorn, activate Prodigal Sorcerer, and activate Mikokoro.
    set_priority_window(&mut runner, P0, Phase::PreCombatMain, P0);
    assert!(has_cast_offer(&runner, p0_bolt));
    assert!(has_cast_offer(&runner, p0_briarhorn));
    assert!(has_activate_offer(&runner, p0_sorcerer, 0));
    assert!(has_activate_offer(&runner, p0_mikokoro, 1));
    assert!(runner.act(activate_action(p0_mikokoro, 1)).is_ok());
    resolve_all(&mut runner);
    assert!(runner.act(activate_action(p0_sorcerer, 0)).is_ok());
    // Choose target P1 and resolve
    runner
        .act(GameAction::SelectTargets {
            targets: vec![engine::types::ability::TargetRef::Player(P1)],
        })
        .expect("select target for Prodigal Sorcerer");
    resolve_all(&mut runner);
    fill_rich_mana(&mut runner, P0);
    assert!(runner.act(cast_action(&runner, p0_bolt)).is_ok());
    runner
        .act(GameAction::SelectTargets {
            targets: vec![engine::types::ability::TargetRef::Player(P1)],
        })
        .expect("select target for Lightning Bolt");
    resolve_all(&mut runner);
    fill_rich_mana(&mut runner, P0);
    assert!(try_cast_normal(&mut runner, p0_briarhorn).is_ok());
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&p0_briarhorn].zone,
        Zone::Battlefield
    );

    // Paired positive reach-guard: in PostCombatMain, P1 can cast Lightning Bolt & Briarhorn
    // and activate Prodigal Sorcerer & Mikokoro with Yuriko still on battlefield.
    fill_rich_mana(&mut runner, P1);
    set_priority_window(&mut runner, P0, Phase::PostCombatMain, P1);
    assert!(has_cast_offer(&runner, p1_bolt));
    assert!(has_cast_offer(&runner, p1_briarhorn));
    assert!(has_activate_offer(&runner, p1_sorcerer, 0));
    assert!(has_activate_offer(&runner, p1_mikokoro, 1));
    assert!(runner.act(activate_action(p1_mikokoro, 1)).is_ok());
}

// ---------------------------------------------------------------------------
// Row V3: Yuriko & Hand to Hand EXEMPT CR 605.1a mana abilities during combat
// ---------------------------------------------------------------------------

#[test]
fn v3_yuriko_and_hand_to_hand_exempt_mana_abilities_during_combat() {
    for use_yuriko in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::DeclareAttackers);
        if use_yuriko {
            add_yuriko(&mut s, P0);
        } else {
            add_hand_to_hand(&mut s, P0);
        }

        let p0_forest = s.add_basic_land(P0, ManaColor::Green);
        let p0_elves = add_llanowar_elves(&mut s, P0);
        let p0_sol_ring = add_sol_ring(&mut s, P0);
        let p0_sorcerer = add_prodigal_sorcerer(&mut s, P0);

        let p1_forest = s.add_basic_land(P1, ManaColor::Green);
        let p1_elves = add_llanowar_elves(&mut s, P1);
        let p1_sol_ring = add_sol_ring(&mut s, P1);
        let p1_sorcerer = add_prodigal_sorcerer(&mut s, P1);

        let mut runner = s.build();
        runner.state_mut().turn_number = 2;
        clear_summoning_sickness(&mut runner, &[p0_elves, p0_sorcerer, p1_elves, p1_sorcerer]);

        for (player, forest, elves, sol_ring, sorcerer) in [
            (P0, p0_forest, p0_elves, p0_sol_ring, p0_sorcerer),
            (P1, p1_forest, p1_elves, p1_sol_ring, p1_sorcerer),
        ] {
            set_priority_window(&mut runner, P0, Phase::DeclareAttackers, player);
            let before = runner.state().players[player.0 as usize].mana_pool.total();

            let forest_sel = find_mana_selection(&runner, player, forest).unwrap_or_else(|| {
                panic!("CR 605.1a: Forest mana selection must be offered during combat (yuriko={use_yuriko}, player={player:?})")
            });
            assert!(
                runner
                    .act(GameAction::TapLandForMana {
                        selection: forest_sel,
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .is_ok(),
                "CR 605.1a: Forest mana ability must succeed during combat (yuriko={use_yuriko}, player={player:?})"
            );
            assert!(
                runner.act(activate_action(elves, 0)).is_ok(),
                "CR 605.1a: Llanowar Elves mana ability must succeed during combat"
            );
            assert!(
                runner.act(activate_action(sol_ring, 0)).is_ok(),
                "CR 605.1a: Sol Ring mana ability must succeed during combat"
            );
            let after = runner.state().players[player.0 as usize].mana_pool.total();
            assert_eq!(
                after - before,
                4,
                "Forest (+1G) + Llanowar Elves (+1G) + Sol Ring (+2C) must add 4 mana"
            );

            // Paired positive reach-guard: non-mana ability IS blocked in the same combat step.
            assert!(
                runner.act(activate_action(sorcerer, 0)).is_err(),
                "Prodigal Sorcerer non-mana ability must stay blocked during combat"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Row V4: Hand to Hand blocks Instant & Fuse split spells, allows Flash creature
// ---------------------------------------------------------------------------

#[test]
fn v4_hand_to_hand_blocks_instants_and_fuse_allows_flash_creatures_during_combat() {
    let db = shared_card_db().expect("integration card fixture must load");

    // Same-window unlocked combat control (WITHOUT Hand to Hand): all three
    // Wear // Tear choices — Wear, Tear, and fused Wear // Tear (CR 702.102b) —
    // are offered in DeclareAttackers, and fused Wear // Tear resolves cleanly
    // destroying both the artifact and the enchantment.
    {
        let mut s_unlocked = GameScenario::new();
        s_unlocked.at_phase(Phase::DeclareAttackers);
        let wear_tear = s_unlocked.add_real_card(P0, "Wear", Zone::Hand, db);
        let artifact_target = add_sol_ring(&mut s_unlocked, P1);
        let enchantment_target = add_greed(&mut s_unlocked, P1);

        let mut unlocked = s_unlocked.build();
        engine::game::rehydrate_game_from_card_db(unlocked.state_mut(), db);
        unlocked.state_mut().turn_number = 2;
        fill_rich_mana(&mut unlocked, P0);
        set_priority_window(&mut unlocked, P0, Phase::DeclareAttackers, P0);

        assert!(
            has_cast_offer(&unlocked, wear_tear),
            "unlocked combat control: Wear // Tear must be offered in DeclareAttackers"
        );
        let mut prompt_runner = GameRunner::from_state(unlocked.state().clone());
        prompt_runner
            .act(cast_action(&prompt_runner, wear_tear))
            .expect("unlocked Wear // Tear in combat opens CastingVariantChoice");
        match &prompt_runner.state().waiting_for {
            WaitingFor::CastingVariantChoice { options, .. } => {
                assert!(
                    options.iter().any(|o| {
                        o.variant == CastingVariant::Normal && o.face == CastingVariantFace::Left
                    }),
                    "unlocked combat must offer (Normal, Left) Wear; got {options:?}"
                );
                assert!(
                    options.iter().any(|o| {
                        o.variant == CastingVariant::Normal && o.face == CastingVariantFace::Right
                    }),
                    "unlocked combat must offer (Normal, Right) Tear; got {options:?}"
                );
                assert!(
                    options.iter().any(|o| {
                        o.variant == CastingVariant::Fuse && o.face == CastingVariantFace::Left
                    }),
                    "CR 702.102b: unlocked combat must offer (Fuse, Left) Wear // Tear; got {options:?}"
                );
            }
            other => panic!(
                "unlocked combat Wear // Tear must surface WaitingFor::CastingVariantChoice, got {other:?}"
            ),
        }

        let outcome = unlocked
            .cast(wear_tear)
            .casting_variant(CastingVariant::Fuse)
            .target_object(artifact_target)
            .target_object(enchantment_target)
            .commit()
            .resolve();
        assert_eq!(
            outcome.state().objects[&artifact_target].zone,
            Zone::Graveyard,
            "unlocked combat fused Wear // Tear must destroy Sol Ring"
        );
        assert_eq!(
            outcome.state().objects[&enchantment_target].zone,
            Zone::Graveyard,
            "unlocked combat fused Wear // Tear must destroy Greed"
        );
    }

    // Same-window locked combat (WITH Hand to Hand):
    let mut s = GameScenario::new();
    s.at_phase(Phase::DeclareAttackers);
    let _hth = add_hand_to_hand(&mut s, P0);
    let bolt = add_bolt(&mut s, P0);
    let briarhorn = add_briarhorn(&mut s, P0);
    let sorcerer = add_prodigal_sorcerer(&mut s, P0);
    let wear_tear = s.add_real_card(P0, "Wear", Zone::Hand, db);
    let artifact_target = add_sol_ring(&mut s, P1);
    let enchantment_target = add_greed(&mut s, P1);

    let mut runner = s.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner.state_mut().turn_number = 2;
    clear_summoning_sickness(&mut runner, &[sorcerer]);
    fill_rich_mana(&mut runner, P0);
    set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P0);

    // 1. Instant spell (Lightning Bolt) is REJECTED with exact prohibition error & absent from legal_actions.
    let bolt_err = runner
        .act(cast_action(&runner, bolt))
        .expect_err("Hand to Hand must reject Lightning Bolt during combat");
    assert!(
        matches!(
            &bolt_err,
            EngineError::ActionNotAllowed(msg)
                if msg == "A static ability prevents casting during this phase/turn"
        ),
        "expected time-scoped casting prohibition error for Lightning Bolt, got {bolt_err:?}"
    );
    assert!(!has_cast_offer(&runner, bolt));

    // 2. Non-mana activated ability (Prodigal Sorcerer) is REJECTED with exact prohibition error.
    let sorc_err = runner
        .act(activate_action(sorcerer, 0))
        .expect_err("Hand to Hand must reject Prodigal Sorcerer activation during combat");
    assert!(
        matches!(
            &sorc_err,
            EngineError::ActionNotAllowed(msg)
                if msg == "Activated abilities can't be activated at this time (CR 602.5 + CR 117.1b)"
        ),
        "expected time-scoped activation prohibition error for Prodigal Sorcerer, got {sorc_err:?}"
    );

    // 3. Wear // Tear (Instant // Instant, Fuse): both faces and the fused spell are Instants,
    // so Hand to Hand suppresses all three cast choices available in the unlocked combat window.
    assert!(!has_cast_offer(&runner, wear_tear));
    let wt_err = runner
        .act(cast_action(&runner, wear_tear))
        .expect_err("Hand to Hand must reject Wear // Tear during combat");
    assert!(
        matches!(
            &wt_err,
            EngineError::ActionNotAllowed(msg)
                if msg == "A static ability prevents casting during this phase/turn"
        ),
        "expected time-scoped casting prohibition error for Wear // Tear, got {wt_err:?}"
    );

    // 4. Non-instant Flash creature (Briarhorn) SUCCEEDS during combat and enters battlefield!
    assert!(has_cast_offer(&runner, briarhorn));
    assert!(
        try_cast_normal(&mut runner, briarhorn).is_ok(),
        "CR 601.3: Hand to Hand only prohibits instant spells — Flash creature Briarhorn must succeed"
    );
    runner.resolve_top();
    assert_eq!(runner.state().objects[&briarhorn].zone, Zone::Battlefield);
    // Clear Briarhorn's ETB target prompt/stack cleanly before PreCombatMain reach-guard.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(briarhorn)],
            })
            .expect("select target for Briarhorn ETB");
    }
    resolve_all(&mut runner);

    // Paired positive reach-guard: in PreCombatMain under Hand to Hand, BOTH Lightning Bolt
    // and fused Wear // Tear succeed cleanly!
    fill_rich_mana(&mut runner, P0);
    set_priority_window(&mut runner, P0, Phase::PreCombatMain, P0);
    assert!(has_cast_offer(&runner, bolt));
    assert!(has_cast_offer(&runner, wear_tear));
    let outcome = runner
        .cast(wear_tear)
        .casting_variant(CastingVariant::Fuse)
        .target_object(artifact_target)
        .target_object(enchantment_target)
        .commit()
        .resolve();
    assert_eq!(
        outcome.state().objects[&artifact_target].zone,
        Zone::Graveyard
    );
    assert_eq!(
        outcome.state().objects[&enchantment_target].zone,
        Zone::Graveyard
    );
}

/// CR 702.102b + CR 709.4a + CR 709.4d: Discriminates the `fused` parameter passed
/// into `is_blocked_by_cant_cast_during_for` / `cant_cast_filter_matches_for`.
///
/// Synthetic justification: Nearest printed cards are **Hand to Hand** (time-scoped
/// combat `CantCastDuring`) and **Meddling Mage** / **Nevermore** (named-card casting
/// prohibition via `TargetFilter::HasChosenName` + `ChosenAttribute::CardName`). A
/// synthetic discriminator is required because (a) Wear // Tear's halves are both
/// instants, so `Hand to Hand` ("can't cast instant spells") blocks all three
/// Wear // Tear choices alike and cannot isolate `fused`, and (b) `apply_casting_variant_characteristics` sets `fused_split_spell`,
/// which `spell_cast_record_for` ORs with `fused_hint`. By contrast,
/// `cant_cast_filter_matches_for` dispatches `TargetFilter::HasChosenName` to
/// `filter::spell_has_chosen_name(spell_obj, fused, chosen)`, which reads ONLY the
/// `fused` flag (`card_names_match(&spell.name, chosen) || (fused && right_half_has_name(spell, chosen))`).
/// Naming `"Tear"` during combat suppresses both `(Normal, Right)` (`Tear`) and
/// `(Fuse, Left)` (`Wear // Tear`), leaving only `(Normal, Left)` (`Wear`), which
/// auto-selects into `WaitingFor::TargetSelection` across two legal `Sol Ring` targets.
#[test]
fn v4_cant_cast_during_fused_projection_discriminates_fused_flag() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let wear_tear = s.add_real_card(P0, "Wear", Zone::Hand, db);
    let artifact_target_a = add_sol_ring(&mut s, P1);
    let artifact_target_b = add_sol_ring(&mut s, P1);
    let enchantment_target = add_greed(&mut s, P1);
    // Non-artifact, non-enchantment creature permanent carrying the synthetic combat name lock.
    let lock = s
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();

    let mut base_runner = s.build();
    engine::game::rehydrate_game_from_card_db(base_runner.state_mut(), db);
    base_runner.state_mut().turn_number = 2;
    fill_rich_mana(&mut base_runner, P0);

    // Attach the synthetic CantCastDuring(DuringCombat) + HasChosenName("Tear") AFTER
    // rehydration, on BOTH `base_static_definitions` and `static_definitions` so
    // `evaluate_layers` preserves it.
    let name_lock_def = StaticDefinition::new(StaticMode::CantCastDuring {
        who: ProhibitionScope::AllPlayers,
        when: CastingProhibitionCondition::DuringCombat,
    })
    .affected(TargetFilter::HasChosenName);
    {
        let lock_obj = base_runner
            .state_mut()
            .objects
            .get_mut(&lock)
            .expect("synthetic lock creature");
        Arc::make_mut(&mut lock_obj.base_static_definitions).push(name_lock_def.clone());
        lock_obj.static_definitions.push(name_lock_def);
        lock_obj
            .chosen_attributes
            .push(ChosenAttribute::CardName("Tear".to_string()));
    }

    // Unlocked window (PreCombatMain): all three Wear // Tear choices are offered.
    let mut precombat = GameRunner::from_state(base_runner.state().clone());
    set_priority_window(&mut precombat, P0, Phase::PreCombatMain, P0);
    assert!(
        has_cast_offer(&precombat, wear_tear),
        "PreCombatMain must offer Wear // Tear"
    );
    precombat
        .act(cast_action(&precombat, wear_tear))
        .expect("PreCombatMain opens all 3 Wear // Tear choices");
    match &precombat.state().waiting_for {
        WaitingFor::CastingVariantChoice { options, .. } => {
            assert_eq!(
                options.len(),
                3,
                "PreCombatMain must offer all 3 Wear // Tear options; got {options:?}"
            );
            assert!(options.iter().any(|o| {
                o.variant == CastingVariant::Normal && o.face == CastingVariantFace::Left
            }));
            assert!(options.iter().any(|o| {
                o.variant == CastingVariant::Normal && o.face == CastingVariantFace::Right
            }));
            assert!(options.iter().any(|o| {
                o.variant == CastingVariant::Fuse && o.face == CastingVariantFace::Left
            }));
        }
        other => panic!(
            "PreCombatMain Wear // Tear must surface WaitingFor::CastingVariantChoice, got {other:?}"
        ),
    }

    // Locked window (DeclareAttackers): naming "Tear" during combat suppresses both
    // (Normal, Right) and (Fuse, Left), leaving only (Normal, Left) Wear, which
    // auto-selects into WaitingFor::TargetSelection with both Sol Ring targets.
    let mut combat = base_runner;
    set_priority_window(&mut combat, P0, Phase::DeclareAttackers, P0);
    assert!(
        has_cast_offer(&combat, wear_tear),
        "Wear half alone is not named Tear and must still be offered in combat"
    );
    combat
        .act(cast_action(&combat, wear_tear))
        .expect("sole remaining Wear half auto-selects into target selection");
    assert!(
        matches!(
            &combat.state().waiting_for,
            WaitingFor::TargetSelection {
                player,
                pending_cast,
                target_slots,
                ..
            } if *player == P0
                && pending_cast.object_id == wear_tear
                && pending_cast.casting_variant == CastingVariant::Normal
                && target_slots.len() == 1
                && target_slots[0].legal_targets.len() == 2
                && target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(artifact_target_a))
                && target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(artifact_target_b))
        ),
        "CR 702.102b + CR 709.4a + CR 709.4d: naming Tear during combat must suppress both Tear and fused Wear // Tear, auto-selecting Wear into TargetSelection with both Sol Ring targets; got {:?}",
        combat.state().waiting_for
    );

    combat
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(artifact_target_a)],
        })
        .expect("select first Sol Ring for Wear");
    resolve_all(&mut combat);
    assert_eq!(
        combat.state().objects[&artifact_target_a].zone,
        Zone::Graveyard,
        "targeted Sol Ring must be destroyed by Wear"
    );
    assert_eq!(
        combat.state().objects[&artifact_target_b].zone,
        Zone::Battlefield,
        "untargeted Sol Ring must remain on the battlefield"
    );
    assert_eq!(
        combat.state().objects[&enchantment_target].zone,
        Zone::Battlefield,
        "Greed must remain on the battlefield because fused Tear was suppressed"
    );
}

// ---------------------------------------------------------------------------
// Row V5: Grand Abolisher & Myrel block opponents' spells + artifact/creature/
// enchantment abilities (incl. mana abilities), allow lands, follow controller
// ---------------------------------------------------------------------------

#[test]
fn v5_grand_abolisher_and_myrel_block_opponents_during_your_turn_and_follow_controller() {
    for use_abolisher in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P0, &["Plains", "Plains"]);
        s.with_library_top(P1, &["Plains", "Plains"]);

        let lock_id = if use_abolisher {
            add_grand_abolisher(&mut s, P0)
        } else {
            add_myrel(&mut s, P0)
        };

        let p0_bolt = add_bolt(&mut s, P0);
        let p0_sol = add_sol_ring(&mut s, P0);
        let p0_elves = add_llanowar_elves(&mut s, P0);

        let p1_bolt = add_bolt(&mut s, P1);
        let p1_sol = add_sol_ring(&mut s, P1);
        let p1_elves = add_llanowar_elves(&mut s, P1);
        let p1_sorcerer = add_prodigal_sorcerer(&mut s, P1);
        let p1_greed = add_greed(&mut s, P1);
        let p1_synod = add_seat_of_the_synod(&mut s, P1);
        let p1_forest = s.add_basic_land(P1, ManaColor::Green);
        let p1_mikokoro = add_mikokoro(&mut s, P1);
        let p1_act_of_treason = s
            .add_spell_to_hand_from_oracle(P1, "Act of Treason", false, ACT_OF_TREASON_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            })
            .id();

        let mut runner = s.build();
        runner.state_mut().turn_number = 2;
        clear_summoning_sickness(&mut runner, &[p0_elves, p1_elves, p1_sorcerer]);
        fill_rich_mana(&mut runner, P0);
        fill_rich_mana(&mut runner, P1);

        // Capture an engine-authored ManaSourceSelection for Seat of the Synod on P1's turn
        // so we can ALSO test hostile direct `TapLandForMana` submission while blocked on P0's turn.
        set_priority_window(&mut runner, P1, Phase::PreCombatMain, P1);
        let synod_selection = find_mana_selection(&runner, P1, p1_synod)
            .expect("Seat of the Synod must have a mana selection on P1's turn");

        // On P0's turn, P1 holds priority:
        set_priority_window(&mut runner, P0, Phase::PreCombatMain, P1);
        assert!(runner.act(cast_action(&runner, p1_bolt)).is_err());
        assert!(!has_cast_offer(&runner, p1_bolt));
        assert!(runner.act(activate_action(p1_sol, 0)).is_err());
        assert!(!has_activate_offer(&runner, p1_sol, 0));
        assert!(runner.act(activate_action(p1_elves, 0)).is_err());
        assert!(!has_activate_offer(&runner, p1_elves, 0));
        assert!(runner.act(activate_action(p1_sorcerer, 0)).is_err());
        assert!(!has_activate_offer(&runner, p1_sorcerer, 0));
        assert!(runner.act(activate_action(p1_greed, 0)).is_err());
        assert!(!has_activate_offer(&runner, p1_greed, 0));
        // Seat of the Synod is an Artifact Land -> omitted from activatable selections AND rejected!
        assert!(
            find_mana_selection(&runner, P1, p1_synod).is_none(),
            "Artifact Land Seat of the Synod must be omitted from mana selections under Grand Abolisher / Myrel"
        );
        assert!(
            runner
                .act(GameAction::TapLandForMana {
                    selection: synod_selection.clone(),
                    payment_mode: CastPaymentMode::Auto,
                })
                .is_err(),
            "Artifact Land Seat of the Synod must be rejected by TapLandForMana under Grand Abolisher / Myrel"
        );
        assert!(runner.act(activate_action(p1_synod, 0)).is_err());
        assert!(!has_activate_offer(&runner, p1_synod, 0));

        // Pure Lands (Forest mana + Mikokoro non-mana) ARE allowed for P1!
        let forest_sel = find_mana_selection(&runner, P1, p1_forest)
            .expect("non-artifact Land Forest must be offered under Grand Abolisher / Myrel");
        assert!(
            runner
                .act(GameAction::TapLandForMana {
                    selection: forest_sel,
                    payment_mode: CastPaymentMode::Auto,
                })
                .is_ok(),
            "non-artifact Land Forest must remain activatable under Grand Abolisher / Myrel"
        );
        assert!(
            runner.act(activate_action(p1_mikokoro, 1)).is_ok(),
            "non-artifact Land Mikokoro non-mana ability must remain activatable under Grand Abolisher / Myrel"
        );
        resolve_all(&mut runner);

        // P0's own spells and artifact/creature abilities remain legal on P0's turn.
        set_priority_window(&mut runner, P0, Phase::PreCombatMain, P0);
        assert!(runner.act(activate_action(p0_sol, 0)).is_ok());
        assert!(runner.act(activate_action(p0_elves, 0)).is_ok());
        assert!(has_cast_offer(&runner, p0_bolt));

        // Paired positive reach-guard: advance to P1's turn -> P1 is completely unblocked!
        fill_rich_mana(&mut runner, P1);
        set_priority_window(&mut runner, P1, Phase::PreCombatMain, P1);
        assert!(runner.act(activate_action(p1_sol, 0)).is_ok());
        assert!(runner.act(activate_action(p1_elves, 0)).is_ok());
        assert!(runner
            .act(GameAction::TapLandForMana {
                selection: synod_selection,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_ok());
        assert!(runner.act(activate_action(p1_greed, 0)).is_ok());
        resolve_all(&mut runner);
        assert!(runner.act(activate_action(p1_sorcerer, 0)).is_ok());
        runner
            .act(GameAction::SelectTargets {
                targets: vec![engine::types::ability::TargetRef::Player(P0)],
            })
            .expect("select target for P1 Prodigal Sorcerer");
        resolve_all(&mut runner);
        assert!(has_cast_offer(&runner, p1_bolt));

        // Hostile controller divergence (CR 109.5): P1 casts real Act of Treason on P1's turn
        // to steal Grand Abolisher / Myrel in Layer 2 -> now P0 is blocked and P1 stays unblocked!
        untap_all(&mut runner, &[p0_sol, p1_sol]);
        fill_rich_mana(&mut runner, P1);
        set_priority_window(&mut runner, P1, Phase::PreCombatMain, P1);
        runner
            .act(cast_action(&runner, p1_act_of_treason))
            .expect("P1 casts Act of Treason on P1's turn");
        runner
            .act(GameAction::SelectTargets {
                targets: vec![engine::types::ability::TargetRef::Object(lock_id)],
            })
            .expect("target Grand Abolisher / Myrel with Act of Treason");
        resolve_all(&mut runner);
        assert_eq!(
            runner.state().objects[&lock_id].controller,
            P1,
            "sanity: Act of Treason must transfer control of Grand Abolisher / Myrel to P1"
        );
        set_priority_window(&mut runner, P1, Phase::PreCombatMain, P0);
        assert!(
            runner.act(cast_action(&runner, p0_bolt)).is_err(),
            "CR 109.5: after control transfers to P1 on P1's turn, P0 must be blocked"
        );
        assert!(
            runner.act(activate_action(p0_sol, 0)).is_err(),
            "CR 109.5: after control transfers to P1 on P1's turn, P0's Sol Ring must be blocked"
        );
        set_priority_window(&mut runner, P1, Phase::PreCombatMain, P1);
        assert!(
            runner.act(activate_action(p1_sol, 0)).is_ok(),
            "CR 109.5: new controller P1 is unblocked on P1's turn"
        );
    }
}

// ---------------------------------------------------------------------------
// Row V6: CR 109.2 zone boundary — Hand Cycling & Graveyard abilities allowed
// under Grand Abolisher / Myrel, blocked under Yuriko / Hand to Hand
// ---------------------------------------------------------------------------

#[test]
fn v6_cr109_2_zone_boundary_hand_cycling_and_graveyard_activations() {
    // Part 1: Under Grand Abolisher AND Myrel on P0's turn, P1 can cycle Street Wraith
    // in hand and activate Reassembling Skeleton from graveyard, while P1's battlefield
    // Prodigal Sorcerer IS blocked.
    for use_abolisher in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P1, &["Swamp", "Swamp"]);
        if use_abolisher {
            add_grand_abolisher(&mut s, P0);
        } else {
            add_myrel(&mut s, P0);
        }
        let mut sw = s.add_creature_to_hand(P1, "Street Wraith", 3, 4);
        sw.from_oracle_text_with_keywords(&["Swampwalk", "Cycling"], STREET_WRAITH_ORACLE);
        let street_wraith = sw.id();

        let mut skel = s.add_creature_to_graveyard(P1, "Reassembling Skeleton", 1, 1);
        skel.from_oracle_text(REASSEMBLING_SKELETON_ORACLE);
        let skeleton = skel.id();

        let bf_sorcerer = add_prodigal_sorcerer(&mut s, P1);

        let mut runner = s.build();
        runner.state_mut().turn_number = 2;
        clear_summoning_sickness(&mut runner, &[bf_sorcerer]);
        fill_rich_mana(&mut runner, P1);
        set_priority_window(&mut runner, P0, Phase::PreCombatMain, P1);

        let cycling_idx = runner.state().objects[&street_wraith]
            .abilities
            .iter()
            .position(|a| a.ability_tag == Some(AbilityTag::Cycling))
            .expect("Street Wraith must have Cycling ability");

        // Positive reach-guard: battlefield Prodigal Sorcerer IS blocked by Grand Abolisher / Myrel.
        assert!(
            runner.act(activate_action(bf_sorcerer, 0)).is_err(),
            "battlefield Prodigal Sorcerer must be blocked"
        );

        // CR 109.2: Cycling Street Wraith from hand SUCCEEDS!
        let life_before = runner.state().players[1].life;
        assert!(
            runner
                .act(activate_action(street_wraith, cycling_idx))
                .is_ok(),
            "CR 109.2: Street Wraith cycling in hand must succeed under Grand Abolisher / Myrel"
        );
        resolve_all(&mut runner);
        assert_eq!(runner.state().objects[&street_wraith].zone, Zone::Graveyard);
        assert_eq!(runner.state().players[1].life, life_before - 2);

        // CR 117.3b: Active player (P0) receives priority after stack resolves; P0 passes to P1.
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority back to P1");
        assert_eq!(runner.state().priority_player, P1);

        // CR 109.2: Activating Reassembling Skeleton from graveyard SUCCEEDS!
        assert!(
            runner.act(activate_action(skeleton, 0)).is_ok(),
            "CR 109.2: Reassembling Skeleton in graveyard must succeed under Grand Abolisher / Myrel"
        );
        resolve_all(&mut runner);
        assert_eq!(runner.state().objects[&skeleton].zone, Zone::Battlefield);
        assert!(runner.state().objects[&skeleton].tapped);
    }

    // Part 2: Paired positive reach-guard — under Yuriko AND Hand to Hand (`affected: None`)
    // during combat, BOTH Street Wraith cycling in hand AND Reassembling Skeleton in graveyard
    // ARE BLOCKED!
    for use_yuriko in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::DeclareAttackers);
        s.with_library_top(P1, &["Swamp"]);
        if use_yuriko {
            add_yuriko(&mut s, P0);
        } else {
            add_hand_to_hand(&mut s, P0);
        }
        let mut sw = s.add_creature_to_hand(P1, "Street Wraith", 3, 4);
        sw.from_oracle_text_with_keywords(&["Swampwalk", "Cycling"], STREET_WRAITH_ORACLE);
        let street_wraith = sw.id();

        let mut skel = s.add_creature_to_graveyard(P1, "Reassembling Skeleton", 1, 1);
        skel.from_oracle_text(REASSEMBLING_SKELETON_ORACLE);
        let skeleton = skel.id();

        let mut runner = s.build();
        fill_rich_mana(&mut runner, P1);
        set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P1);

        let cycling_idx = runner.state().objects[&street_wraith]
            .abilities
            .iter()
            .position(|a| a.ability_tag == Some(AbilityTag::Cycling))
            .expect("Street Wraith must have Cycling ability");

        assert!(
            runner
                .act(activate_action(street_wraith, cycling_idx))
                .is_err(),
            "Yuriko / Hand to Hand (affected: None) MUST block Cycling in hand during combat"
        );
        assert!(
            runner.act(activate_action(skeleton, 0)).is_err(),
            "Yuriko / Hand to Hand (affected: None) MUST block graveyard activation during combat"
        );
    }
}

// ---------------------------------------------------------------------------
// Row V7: Multi-authority attribution — Yuriko + Grand Abolisher simultaneously
// ---------------------------------------------------------------------------

#[test]
fn v7_multi_authority_attribution_yuriko_and_grand_abolisher_together() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::DeclareAttackers);
    let yuriko = add_yuriko(&mut s, P0);
    let abolisher = add_grand_abolisher(&mut s, P0);
    let p1_elves = add_llanowar_elves(&mut s, P1);
    let p1_sorcerer = add_prodigal_sorcerer(&mut s, P1);
    let p0_sorcerer = add_prodigal_sorcerer(&mut s, P0);
    let p1_forest = s.add_basic_land(P1, ManaColor::Green);

    let mut runner = s.build();
    runner.state_mut().turn_number = 2;
    clear_summoning_sickness(&mut runner, &[p1_elves, p1_sorcerer, p0_sorcerer]);

    // During P0's combat (DeclareAttackers):
    set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P1);
    runner.state_mut().layers_dirty.mark_full();
    finalize_public_state(runner.state_mut());

    // (a) P1's Llanowar Elves mana ability: ONLY Abolisher (Yuriko exempts mana abilities).
    assert_eq!(
        blocked_summary(&runner, p1_elves),
        vec![(0, vec![abolisher], AbilityBlockKind::CantActivateDuring)],
        "P1's Llanowar Elves must attribute ONLY Grand Abolisher (Yuriko exempts mana abilities)"
    );
    // (b) P1's Prodigal Sorcerer: BOTH Yuriko and Abolisher (sorted, deduped).
    let mut both = vec![yuriko, abolisher];
    both.sort_unstable();
    assert_eq!(
        blocked_summary(&runner, p1_sorcerer),
        vec![(0, both, AbilityBlockKind::CantActivateDuring)],
        "P1's Prodigal Sorcerer must attribute BOTH Yuriko and Grand Abolisher during combat"
    );
    // (c) P0's Prodigal Sorcerer: ONLY Yuriko (Abolisher only blocks opponents).
    assert_eq!(
        blocked_summary(&runner, p0_sorcerer),
        vec![(0, vec![yuriko], AbilityBlockKind::CantActivateDuring)],
        "P0's Prodigal Sorcerer must attribute ONLY Yuriko during combat"
    );
    // (d) P1's Forest: NOT blocked, taps cleanly for {G}.
    assert!(blocked_summary(&runner, p1_forest).is_empty());
    let forest_sel =
        find_mana_selection(&runner, P1, p1_forest).expect("P1's Forest must remain activatable");
    assert!(runner
        .act(GameAction::TapLandForMana {
            selection: forest_sel,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_ok());

    // Paired positive reach-guard: in P0's PreCombatMain, Yuriko's combat lock drops off!
    set_priority_window(&mut runner, P0, Phase::PreCombatMain, P1);
    runner.state_mut().layers_dirty.mark_full();
    finalize_public_state(runner.state_mut());
    assert_eq!(
        blocked_summary(&runner, p1_sorcerer),
        vec![(0, vec![abolisher], AbilityBlockKind::CantActivateDuring)],
        "in PreCombatMain, P1's Prodigal Sorcerer attributes ONLY Grand Abolisher"
    );
    assert!(
        blocked_summary(&runner, p0_sorcerer).is_empty(),
        "in PreCombatMain, P0's Prodigal Sorcerer is unblocked"
    );
}

// ---------------------------------------------------------------------------
// Row V8: Keyword activation gates — Crew (CR 702.122a), Ninjutsu (CR 702.49a),
// Station (CR 702.184a), & Saddle (CR 702.171a)
// ---------------------------------------------------------------------------

#[test]
fn v8_keyword_activation_gates_crew_and_ninjutsu_runtime_and_candidates() {
    // Part A: Yuriko during DeclareBlockers blocks P0's Ninjutsu & Crew (preflight +
    // legal_actions + runtime); removing Yuriko unlocks both independently.
    for with_yuriko in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::DeclareBlockers);
        if with_yuriko {
            add_yuriko(&mut s, P0);
        }
        let attacker = s
            .add_creature(P0, "Elite Vanguard", 2, 1)
            .with_subtypes(vec!["Human", "Soldier"])
            .id();
        let mut copter_b =
            s.add_artifact_from_oracle(P0, "Smuggler's Copter", SMUGGLERS_COPTER_ORACLE);
        copter_b
            .from_oracle_text_with_keywords(&["Flying", "Crew"], SMUGGLERS_COPTER_ORACLE)
            .with_subtypes(vec!["Vehicle"]);
        let copter = copter_b.id();

        let mut shinobi_b = s.add_creature_to_hand(P0, "Mistblade Shinobi", 1, 1);
        shinobi_b.from_oracle_text_with_keywords(&["Ninjutsu"], MISTBLADE_SHINOBI_ORACLE);
        let shinobi = shinobi_b.id();

        let mut runner = s.build();
        runner.state_mut().turn_number = 2;
        clear_summoning_sickness(&mut runner, &[attacker]);
        fill_rich_mana(&mut runner, P0);
        let mut combat = CombatState::default();
        combat
            .attackers
            .push(AttackerInfo::attacking_player(attacker, P1));
        runner.state_mut().combat = Some(combat);
        set_priority_window(&mut runner, P0, Phase::DeclareBlockers, P0);

        let crew_action = GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![],
        };
        let ninjutsu_action = GameAction::ActivateNinjutsu {
            ninjutsu_object_id: shinobi,
            creature_to_return: attacker,
        };
        let actions = legal_actions(runner.state());
        let has_crew = actions.iter().any(
            |a| matches!(a, GameAction::CrewVehicle { vehicle_id, .. } if *vehicle_id == copter),
        );
        let has_ninjutsu = actions.iter().any(|a| {
            matches!(
                a,
                GameAction::ActivateNinjutsu {
                    ninjutsu_object_id,
                    ..
                } if *ninjutsu_object_id == shinobi
            )
        });
        let preflight = keyword_priority_preflight_for_tests(runner.state());

        if with_yuriko {
            assert!(
                !has_crew,
                "Yuriko must remove Crew from legal_actions during combat"
            );
            assert!(
                !has_ninjutsu,
                "Yuriko must remove Ninjutsu from legal_actions during combat"
            );
            assert_eq!(
                preflight,
                KeywordPriorityPreflightCounts {
                    crew: 0,
                    station: 0,
                    saddle: 0,
                    ninjutsu: 0,
                    play_face_down: 0,
                    preflight: PriorityPreflightSummary::Actionless,
                },
                "Yuriko must suppress Crew/Ninjutsu preflight to Actionless (never ReducerRejected)"
            );
            let crew_err = runner
                .act(crew_action)
                .expect_err("Yuriko must reject Crew during combat");
            assert!(
                matches!(
                    &crew_err,
                    EngineError::ActionNotAllowed(msg)
                        if msg == "Activated abilities of this permanent can't be activated at this time (CR 602.5 + CR 702.122a)"
                ),
                "expected time-scoped Crew prohibition error under Yuriko, got {crew_err:?}"
            );
            let ninjutsu_err = runner
                .act(ninjutsu_action)
                .expect_err("Yuriko must reject Ninjutsu during combat");
            assert!(
                matches!(
                    &ninjutsu_err,
                    EngineError::InvalidAction(msg)
                        if msg == "Activated abilities can't be activated at this time (CR 602.5 + CR 702.49a)"
                ),
                "expected time-scoped Ninjutsu prohibition error under Yuriko, got {ninjutsu_err:?}"
            );
        } else {
            assert!(
                has_crew,
                "positive reach-guard: Crew offered without Yuriko"
            );
            assert!(
                has_ninjutsu,
                "positive reach-guard: Ninjutsu offered without Yuriko"
            );
            assert_eq!(preflight.crew, 1);
            assert_eq!(preflight.ninjutsu, 1);
            assert_eq!(preflight.preflight, PriorityPreflightSummary::Actionable);

            // Clone 1: Crew Vehicle resolves Smuggler's Copter into a creature.
            let mut crew_runner = GameRunner::from_state(runner.state().clone());
            crew_runner
                .act(crew_action)
                .expect("unlocked Crew opens payer prompt");
            assert!(
                matches!(
                    crew_runner.state().waiting_for,
                    WaitingFor::CrewVehicle {
                        player,
                        vehicle_id,
                        crew_power: 1,
                        ref eligible_creatures,
                        ..
                    } if player == P0 && vehicle_id == copter && eligible_creatures == &[attacker]
                ),
                "unlocked Crew must surface WaitingFor::CrewVehicle; got {:?}",
                crew_runner.state().waiting_for
            );
            crew_runner
                .act(GameAction::CrewVehicle {
                    vehicle_id: copter,
                    creature_ids: vec![attacker],
                })
                .expect("submit Elite Vanguard to Crew");
            resolve_all(&mut crew_runner);
            assert!(
                crew_runner.state().objects[&copter]
                    .card_types
                    .core_types
                    .contains(&CoreType::Creature),
                "unlocked Crew must turn Smuggler's Copter into a creature"
            );

            // Clone 2: Ninjutsu puts Mistblade Shinobi onto the battlefield.
            let mut ninjutsu_runner = runner;
            ninjutsu_runner
                .act(ninjutsu_action)
                .expect("positive reach-guard: Ninjutsu succeeds without Yuriko");
            assert_eq!(
                ninjutsu_runner.state().objects[&shinobi].zone,
                Zone::Battlefield
            );
        }
    }

    // Part B: Grand Abolisher on P0's turn blocking P1's Smuggler's Copter Crew —
    // BOTH unlocked (`with_abolisher = false`) and locked (`with_abolisher = true`)
    // run in the IDENTICAL priority window (active = P0, phase = PreCombatMain, priority = P1).
    for with_abolisher in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        if with_abolisher {
            add_grand_abolisher(&mut s, P0);
        }
        let pilot = s.add_creature(P1, "Elite Vanguard", 2, 1).id();
        let mut copter_b =
            s.add_artifact_from_oracle(P1, "Smuggler's Copter", SMUGGLERS_COPTER_ORACLE);
        copter_b
            .from_oracle_text_with_keywords(&["Flying", "Crew"], SMUGGLERS_COPTER_ORACLE)
            .with_subtypes(vec!["Vehicle"]);
        let copter = copter_b.id();

        let mut runner = s.build();
        runner.state_mut().turn_number = 2;
        clear_summoning_sickness(&mut runner, &[pilot]);
        set_priority_window(&mut runner, P0, Phase::PreCombatMain, P1);

        let has_crew = legal_actions(runner.state()).iter().any(
            |a| matches!(a, GameAction::CrewVehicle { vehicle_id, .. } if *vehicle_id == copter),
        );
        let preflight = keyword_priority_preflight_for_tests(runner.state());

        if !with_abolisher {
            assert!(
                has_crew,
                "unlocked control: P1's Crew must be offered on P0's turn without Grand Abolisher"
            );
            assert_eq!(preflight.crew, 1);
            assert_eq!(preflight.preflight, PriorityPreflightSummary::Actionable);

            runner
                .act(GameAction::CrewVehicle {
                    vehicle_id: copter,
                    creature_ids: vec![],
                })
                .expect("unlocked Crew opens payer prompt");
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::CrewVehicle {
                        player,
                        vehicle_id,
                        crew_power: 1,
                        ref eligible_creatures,
                        ..
                    } if player == P1 && vehicle_id == copter && eligible_creatures == &[pilot]
                ),
                "unlocked P1 Crew on P0's turn must surface WaitingFor::CrewVehicle with Elite Vanguard; got {:?}",
                runner.state().waiting_for
            );
            runner
                .act(GameAction::CrewVehicle {
                    vehicle_id: copter,
                    creature_ids: vec![pilot],
                })
                .expect("submit Elite Vanguard to Crew");
            assert!(
                runner.state().objects[&pilot].tapped,
                "Elite Vanguard must be tapped to pay Crew 1"
            );
            assert_eq!(
                runner.state().stack.len(),
                1,
                "Crew activation must go on the stack"
            );
            resolve_all(&mut runner);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert!(
                runner.state().objects[&copter]
                    .card_types
                    .core_types
                    .contains(&CoreType::Creature),
                "CR 702.122a: unlocked P1 Smuggler's Copter must become a creature on P0's turn"
            );
        } else {
            assert!(
                !has_crew,
                "Grand Abolisher must suppress P1's Crew candidate on P0's turn"
            );
            assert_eq!(
                preflight,
                KeywordPriorityPreflightCounts {
                    crew: 0,
                    station: 0,
                    saddle: 0,
                    ninjutsu: 0,
                    play_face_down: 0,
                    preflight: PriorityPreflightSummary::Actionless,
                },
                "Grand Abolisher must suppress P1's Crew preflight to Actionless on P0's turn"
            );
            let err = runner
                .act(GameAction::CrewVehicle {
                    vehicle_id: copter,
                    creature_ids: vec![],
                })
                .expect_err("Grand Abolisher must reject P1's Crew on P0's turn");
            assert!(
                matches!(
                    &err,
                    EngineError::ActionNotAllowed(msg)
                        if msg == "Activated abilities of this permanent can't be activated at this time (CR 602.5 + CR 702.122a)"
                ),
                "expected time-scoped Crew prohibition error, got {err:?}"
            );
        }
    }
}

/// CR 307.5 + CR 602.5 + CR 702.171a + CR 702.184a (Row V8):
/// Defense-in-depth Station & Saddle preflight and runtime symmetry under
/// `CantActivateDuring`.
///
/// Synthetic justification: No printed card carries
/// `CantActivateDuring(AllPlayers, DuringYourTurn, None)`. The nearest printed cards
/// are **Grand Abolisher** ("During your turn, your opponents can't cast spells or
/// activate abilities of artifacts, creatures, or enchantments.") and **Yuriko, Blade
/// of the Mighty** ("During combat, players can't cast spells or activate abilities
/// that aren't mana abilities."). Because Station (CR 702.184a) and Saddle
/// (CR 702.171a) can only be activated as a sorcery (CR 307.5: active player's main
/// phase, empty stack), neither printed card coincides with a legal Station/Saddle
/// timing window. Independent unlocked clones prove `WaitingFor::StationTarget` and
/// `WaitingFor::SaddleMount` before the synthetic lock suppresses both to `Actionless`
/// and exact `ActionNotAllowed` errors.
#[test]
fn v8_station_and_saddle_preflight_and_runtime_symmetry() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let pilot = s
        .add_creature(P0, "Elite Vanguard", 2, 1)
        .with_subtypes(vec!["Human", "Soldier"])
        .id();
    // Sledge-Class Seedship ({2}{G}, Artifact — Spacecraft, 4/5, Station).
    let mut seedship_b = s.add_artifact_from_oracle(P0, "Sledge-Class Seedship", "");
    seedship_b
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        })
        .with_subtypes(vec!["Spacecraft"])
        .with_keyword(Keyword::Station);
    let seedship = seedship_b.id();
    // Rambling Possum ({2}{G}, Creature — Possum Mount, 3/3, Saddle 1).
    let mut possum_b = s.add_creature(P0, "Rambling Possum", 3, 3);
    possum_b
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        })
        .with_subtypes(vec!["Possum", "Mount"])
        .with_keyword(Keyword::Saddle(1));
    let possum = possum_b.id();

    let mut unlocked = s.build();
    unlocked.state_mut().turn_number = 2;
    {
        let obj = unlocked.state_mut().objects.get_mut(&seedship).unwrap();
        obj.set_copiable_base_power(Some(4));
        obj.set_copiable_base_toughness(Some(5));
        obj.set_power(Some(4));
        obj.set_toughness(Some(5));
    }
    clear_summoning_sickness(&mut unlocked, &[pilot, possum]);
    set_priority_window(&mut unlocked, P0, Phase::PreCombatMain, P0);

    let unlocked_state = unlocked.state().clone();

    // Unlocked preflight checks: both Station and Saddle announced, window Actionable.
    let pre_unlocked = keyword_priority_preflight_for_tests(&unlocked_state);
    assert_eq!(pre_unlocked.station, 1);
    assert_eq!(pre_unlocked.saddle, 1);
    assert_eq!(pre_unlocked.preflight, PriorityPreflightSummary::Actionable);

    // Unlocked legal_actions controls: object-specific Station and Saddle offers are present.
    let unlocked_legal = legal_actions(&unlocked_state);
    assert!(
        unlocked_legal.contains(&GameAction::ActivateStation {
            spacecraft_id: seedship,
            creature_id: None,
        }),
        "unlocked legal_actions must offer ActivateStation for Sledge-Class Seedship; got {unlocked_legal:?}"
    );
    assert!(
        unlocked_legal.contains(&GameAction::SaddleMount {
            mount_id: possum,
            creature_ids: vec![],
        }),
        "unlocked legal_actions must offer SaddleMount for Rambling Possum; got {unlocked_legal:?}"
    );

    // Station unlocked clone: independently surfaces WaitingFor::StationTarget.
    let mut station_unlocked = GameRunner::from_state(unlocked_state.clone());
    station_unlocked
        .act(GameAction::ActivateStation {
            spacecraft_id: seedship,
            creature_id: None,
        })
        .expect("unlocked Station opens StationTarget prompt");
    assert!(
        matches!(
            station_unlocked.state().waiting_for,
            WaitingFor::StationTarget {
                player,
                spacecraft_id,
                ref eligible_creatures,
            } if player == P0 && spacecraft_id == seedship && eligible_creatures.contains(&pilot)
        ),
        "unlocked Station must surface WaitingFor::StationTarget; got {:?}",
        station_unlocked.state().waiting_for
    );

    // Saddle unlocked clone: independently surfaces WaitingFor::SaddleMount.
    let mut saddle_unlocked = GameRunner::from_state(unlocked_state.clone());
    saddle_unlocked
        .act(GameAction::SaddleMount {
            mount_id: possum,
            creature_ids: vec![],
        })
        .expect("unlocked Saddle opens SaddleMount prompt");
    assert!(
        matches!(
            saddle_unlocked.state().waiting_for,
            WaitingFor::SaddleMount {
                player,
                mount_id,
                saddle_power: 1,
                ref eligible_creatures,
                ..
            } if player == P0 && mount_id == possum && eligible_creatures.contains(&pilot)
        ),
        "unlocked Saddle must surface WaitingFor::SaddleMount; got {:?}",
        saddle_unlocked.state().waiting_for
    );

    // Locked state: attach synthetic CantActivateDuring(AllPlayers, DuringYourTurn, None)
    // to BOTH `base_static_definitions` and `static_definitions` on a permanent controlled
    // by P0, then evaluate layers.
    let mut locked_state = unlocked_state;
    let lock_cid = CardId(locked_state.next_object_id);
    let lock_id = create_object(
        &mut locked_state,
        lock_cid,
        P0,
        "Synthetic Main-Phase Activation Lock".to_string(),
        Zone::Battlefield,
    );
    let lock_def = StaticDefinition::new(StaticMode::CantActivateDuring {
        who: ProhibitionScope::AllPlayers,
        when: CastingProhibitionCondition::DuringYourTurn,
        exemption: ActivationExemption::None,
    });
    {
        let obj = locked_state.objects.get_mut(&lock_id).unwrap();
        obj.base_card_types.core_types.push(CoreType::Enchantment);
        obj.card_types = obj.base_card_types.clone();
        Arc::make_mut(&mut obj.base_static_definitions).push(lock_def.clone());
        obj.static_definitions.push(lock_def);
    }
    evaluate_layers(&mut locked_state);

    let pre_locked = keyword_priority_preflight_for_tests(&locked_state);
    assert_eq!(pre_locked.station, 0);
    assert_eq!(pre_locked.saddle, 0);
    assert_eq!(pre_locked.preflight, PriorityPreflightSummary::Actionless);

    let locked_actions = legal_actions(&locked_state);
    assert!(
        !locked_actions
            .iter()
            .any(|a| matches!(a, GameAction::ActivateStation { .. })),
        "locked legal_actions must omit ActivateStation"
    );
    assert!(
        !locked_actions
            .iter()
            .any(|a| matches!(a, GameAction::SaddleMount { .. })),
        "locked legal_actions must omit SaddleMount"
    );

    // Station locked clone: exact time-scoped CR 602.5 + CR 702.184a rejection.
    let mut station_locked = GameRunner::from_state(locked_state.clone());
    let station_err = station_locked
        .act(GameAction::ActivateStation {
            spacecraft_id: seedship,
            creature_id: None,
        })
        .expect_err("CantActivateDuring must reject Station");
    assert!(
        matches!(
            &station_err,
            EngineError::ActionNotAllowed(msg)
                if msg == "Activated abilities of this permanent can't be activated at this time (CR 602.5 + CR 702.184a)"
        ),
        "expected time-scoped Station prohibition error, got {station_err:?}"
    );

    // Saddle locked clone: exact time-scoped CR 602.5 + CR 702.171a rejection.
    let mut saddle_locked = GameRunner::from_state(locked_state);
    let saddle_err = saddle_locked
        .act(GameAction::SaddleMount {
            mount_id: possum,
            creature_ids: vec![],
        })
        .expect_err("CantActivateDuring must reject Saddle");
    assert!(
        matches!(
            &saddle_err,
            EngineError::ActionNotAllowed(msg)
                if msg == "Activated abilities of this permanent can't be activated at this time (CR 602.5 + CR 702.171a)"
        ),
        "expected time-scoped Saddle prohibition error, got {saddle_err:?}"
    );
}

// ---------------------------------------------------------------------------
// Row V9: Loyalty fast path (`can_activate_loyalty_ability_impl`) with real
// printed Teferi, Master of Time + Mycosynth Lattice
// ---------------------------------------------------------------------------

#[test]
fn v9_loyalty_fast_path_teferi_master_of_time_and_mycosynth_lattice() {
    // Subtest 1: Under Yuriko (P0), P1's Teferi, Master of Time [+1] is BLOCKED during combat
    // and ALLOWED during P0's PreCombatMain (proves combat gate, not CR 606.3 timing failure).
    {
        let mut s = GameScenario::new();
        s.at_phase(Phase::DeclareAttackers);
        s.with_library_top(P1, &["Island", "Island"]);
        add_yuriko(&mut s, P0);
        let teferi = s
            .add_planeswalker_from_oracle(
                P1,
                "Teferi, Master of Time",
                "Teferi",
                3,
                TEFERI_MASTER_OF_TIME_ORACLE,
            )
            .id();
        let mut runner = s.build();
        let plus_one_idx = runner.state().objects[&teferi]
            .abilities
            .iter()
            .position(|a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: 1 })))
            .expect("Teferi [+1] loyalty ability");

        set_priority_window(&mut runner, P0, Phase::DeclareAttackers, P1);
        assert!(
            !can_activate_loyalty_ability(runner.state(), teferi, P1, plus_one_idx),
            "CR 606.2 + CR 602.5: Yuriko must block Teferi [+1] via can_activate_loyalty_ability during combat"
        );
        assert!(
            runner.act(activate_action(teferi, plus_one_idx)).is_err(),
            "CR 606.2 + CR 602.5: Yuriko must reject Teferi [+1] via apply() during combat"
        );

        // Paired positive reach-guard: in P0's PreCombatMain with Yuriko STILL on battlefield,
        // Teferi [+1] succeeds on opponent's turn (instant-speed loyalty permission active).
        set_priority_window(&mut runner, P0, Phase::PreCombatMain, P1);
        assert!(
            can_activate_loyalty_ability(runner.state(), teferi, P1, plus_one_idx),
            "positive reach-guard: Teferi [+1] must be legal in PreCombatMain under Yuriko"
        );
        assert!(runner.act(activate_action(teferi, plus_one_idx)).is_ok());
        assert_eq!(
            runner.state().objects[&teferi].loyalty(Reader::Outside),
            Some(4)
        );
    }

    // Subtest 2: Under Grand Abolisher (P0) during P0's PreCombatMain:
    // (a) Plain P1 Teferi (Planeswalker only) [+1] SUCCEEDS.
    {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P1, &["Island"]);
        add_grand_abolisher(&mut s, P0);
        let teferi = s
            .add_planeswalker_from_oracle(
                P1,
                "Teferi, Master of Time",
                "Teferi",
                3,
                TEFERI_MASTER_OF_TIME_ORACLE,
            )
            .id();
        let mut runner = s.build();
        let plus_one_idx = runner.state().objects[&teferi]
            .abilities
            .iter()
            .position(|a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: 1 })))
            .expect("Teferi [+1] loyalty ability");

        set_priority_window(&mut runner, P0, Phase::PreCombatMain, P1);
        assert!(can_activate_loyalty_ability(
            runner.state(),
            teferi,
            P1,
            plus_one_idx
        ));
        assert!(
            runner.act(activate_action(teferi, plus_one_idx)).is_ok(),
            "plain Planeswalker Teferi [+1] must be allowed under Grand Abolisher"
        );
        assert_eq!(
            runner.state().objects[&teferi].loyalty(Reader::Outside),
            Some(4)
        );
    }

    // (b) With Mycosynth Lattice on the battlefield (Layer 4 turns Teferi into an Artifact Planeswalker),
    // Grand Abolisher BLOCKS P1's Teferi [+1] on P0's turn, and ALLOWS it on P1's turn!
    {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P1, &["Island"]);
        add_grand_abolisher(&mut s, P0);
        s.add_artifact_from_oracle(P0, "Mycosynth Lattice", MYCOSYNTH_LATTICE_ORACLE);
        let teferi = s
            .add_planeswalker_from_oracle(
                P1,
                "Teferi, Master of Time",
                "Teferi",
                3,
                TEFERI_MASTER_OF_TIME_ORACLE,
            )
            .id();
        let mut runner = s.build();
        let plus_one_idx = runner.state().objects[&teferi]
            .abilities
            .iter()
            .position(|a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: 1 })))
            .expect("Teferi [+1] loyalty ability");

        set_priority_window(&mut runner, P0, Phase::PreCombatMain, P1);
        assert!(
            runner.state().objects[&teferi]
                .card_types
                .core_types
                .contains(&CoreType::Artifact),
            "sanity: Layer 4 Mycosynth Lattice must make Teferi an Artifact Planeswalker"
        );
        assert!(
            !can_activate_loyalty_ability(runner.state(), teferi, P1, plus_one_idx),
            "Grand Abolisher must block Artifact Planeswalker Teferi [+1] on P0's turn"
        );
        assert!(
            runner.act(activate_action(teferi, plus_one_idx)).is_err(),
            "apply(ActivateAbility) must reject Artifact Planeswalker Teferi [+1] under Grand Abolisher"
        );

        // Paired positive reach-guard: advance to P1's PreCombatMain -> succeeds!
        set_priority_window(&mut runner, P1, Phase::PreCombatMain, P1);
        assert!(can_activate_loyalty_ability(
            runner.state(),
            teferi,
            P1,
            plus_one_idx
        ));
        assert!(runner.act(activate_action(teferi, plus_one_idx)).is_ok());
        assert_eq!(
            runner.state().objects[&teferi].loyalty(Reader::Outside),
            Some(4)
        );
    }
}

// ---------------------------------------------------------------------------
// Row V10: Display dirty-tracking on `PhaseChanged` (CR 506.1)
// ---------------------------------------------------------------------------

#[test]
fn v10_phase_changed_refreshes_blocked_abilities_on_combat_entry_and_exit() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let yuriko = add_yuriko(&mut s, P0);
    let sorcerer = add_prodigal_sorcerer(&mut s, P0);

    let mut runner = s.build();
    runner.state_mut().turn_number = 2;
    clear_summoning_sickness(&mut runner, &[sorcerer]);
    set_priority_window(&mut runner, P0, Phase::PreCombatMain, P0);
    runner.state_mut().layers_dirty.mark_full();
    finalize_public_state(runner.state_mut());

    // PreCombatMain: blocked_abilities must be empty.
    assert!(
        blocked_summary(&runner, sorcerer).is_empty(),
        "Prodigal Sorcerer must not be blocked in PreCombatMain"
    );

    // Advance into BeginCombat via GameRunner::advance_to_phase (PhaseChanged only).
    runner.advance_to_phase(Phase::BeginCombat);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        blocked_summary(&runner, sorcerer),
        vec![(0, vec![yuriko], AbilityBlockKind::CantActivateDuring)],
        "CR 506.1: entering BeginCombat via PhaseChanged must refresh blocked_abilities"
    );

    // Advance to DeclareAttackers, assert and answer the DeclareAttackers prompt,
    // verifying blocked_abilities remains active inside combat.
    runner.advance_to_phase(Phase::DeclareAttackers);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "expected WaitingFor::DeclareAttackers for P0, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        blocked_summary(&runner, sorcerer),
        vec![(0, vec![yuriko], AbilityBlockKind::CantActivateDuring)],
        "CR 506.1: blocked_abilities must remain active in DeclareAttackers"
    );
    runner.declare_attackers(&[]).expect("declare no attackers");

    // Advance out of combat into PostCombatMain via GameRunner::advance_to_phase.
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(
        blocked_summary(&runner, sorcerer).is_empty(),
        "CR 506.1: leaving combat into PostCombatMain via PhaseChanged must clear blocked_abilities"
    );

    // O(1) presence gate: without any CantActivateDuring on battlefield, PhaseChanged is a dirty no-op.
    let mut s_plain = GameScenario::new();
    s_plain.at_phase(Phase::PreCombatMain);
    add_prodigal_sorcerer(&mut s_plain, P0);
    let mut plain_runner = s_plain.build();
    plain_runner.state_mut().layers_dirty.mark_full();
    finalize_public_state(plain_runner.state_mut());
    assert!(
        !plain_runner
            .state()
            .public_state_dirty
            .battlefield_display_dirty,
        "sanity: finalize_public_state clears dirty flags and populates static_presence_index"
    );
    mark_public_state_from_events(
        plain_runner.state_mut(),
        &[GameEvent::PhaseChanged {
            phase: Phase::BeginCombat,
        }],
    );
    assert!(
        !plain_runner
            .state()
            .public_state_dirty
            .battlefield_display_dirty,
        "O(1) gate: PhaseChanged must remain a dirty no-op when no CantActivateDuring is present"
    );
    assert!(
        !plain_runner.state().public_state_dirty.mana_display_dirty,
        "O(1) gate: PhaseChanged must not dirty mana display when no CantActivateDuring is present"
    );
}

// ---------------------------------------------------------------------------
// Row V11: Triggered abilities unaffected (CR 603.2a) & full card playability
// for Yuriko, Blade of the Mighty (CR 506.6) and Myrel, Shield of Argive
// ---------------------------------------------------------------------------

#[test]
fn v11_triggered_abilities_unaffected_and_full_playability_yuriko_and_myrel() {
    // Part A: Yuriko, Blade of the Mighty — attack alone fires & grants DoubleStrike
    // while combat lock is active; attacking with 2 creatures does NOT fire trigger.
    for attack_alone in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::BeginCombat);
        add_yuriko(&mut s, P0);
        let attacker1 = s.add_creature(P0, "Elite Vanguard", 2, 1).id();
        let attacker2 = s.add_creature(P0, "Savannah Lions", 2, 1).id();
        let bolt = add_bolt(&mut s, P1);

        let mut runner = s.build();
        runner.state_mut().turn_number = 2;
        clear_summoning_sickness(&mut runner, &[attacker1, attacker2]);
        fill_rich_mana(&mut runner, P1);
        evaluate_layers(runner.state_mut());
        // Pass through BeginCombat into DeclareAttackers cleanly.
        runner.pass_both_players();

        let attacks = if attack_alone {
            vec![(attacker1, AttackTarget::Player(P1))]
        } else {
            vec![
                (attacker1, AttackTarget::Player(P1)),
                (attacker2, AttackTarget::Player(P1)),
            ]
        };
        runner
            .declare_attackers(&attacks)
            .expect("declare attackers");

        if attack_alone {
            // CR 603.2a: Trigger fires even while Yuriko's own combat lock is active!
            assert_eq!(
                runner.state().stack.len(),
                1,
                "Yuriko's attack-alone trigger must go on the stack during combat"
            );
            // Pass priority to P1 -> P1 still cannot cast Lightning Bolt during combat!
            runner.act(GameAction::PassPriority).expect("P0 pass");
            assert_eq!(runner.state().priority_player, P1);
            assert!(
                runner.act(cast_action(&runner, bolt)).is_err(),
                "Yuriko's combat lock must block P1's Lightning Bolt while trigger is on stack"
            );
            // P1 passes -> trigger resolves and grants DoubleStrike!
            runner.act(GameAction::PassPriority).expect("P1 pass");
            assert!(
                has_keyword(&runner.state().objects[&attacker1], &Keyword::DoubleStrike),
                "CR 506.6 + CR 603.2a: attacking alone must grant DoubleStrike via Yuriko's trigger"
            );
        } else {
            assert!(
                runner.state().stack.is_empty(),
                "CR 506.6 positive reach-guard: attacking with 2 creatures must NOT trigger Yuriko"
            );
            assert!(!has_keyword(
                &runner.state().objects[&attacker1],
                &Keyword::DoubleStrike
            ));
        }
    }

    // Part B: Myrel, Shield of Argive — attacking with Myrel creates X 1/1 colorless
    // Soldier artifact creature tokens (X = Soldiers you control: 1 alone, 2 with Elite Vanguard)
    // while P1 is locked out of casting spells and activating artifact/creature/enchantment abilities.
    for with_extra_soldier in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::BeginCombat);
        let myrel = add_myrel(&mut s, P0);
        if with_extra_soldier {
            s.add_creature(P0, "Elite Vanguard", 2, 1)
                .with_subtypes(vec!["Human", "Soldier"]);
        }
        let p1_bolt = add_bolt(&mut s, P1);
        let p1_sorcerer = add_prodigal_sorcerer(&mut s, P1);

        let mut runner = s.build();
        runner.state_mut().turn_number = 2;
        clear_summoning_sickness(&mut runner, &[myrel, p1_sorcerer]);
        fill_rich_mana(&mut runner, P1);
        evaluate_layers(runner.state_mut());
        runner.pass_both_players();

        runner
            .declare_attackers(&[(myrel, AttackTarget::Player(P1))])
            .expect("declare Myrel attacking");

        // Trigger on stack; P0 passes to P1 -> P1 cannot cast Bolt or activate Prodigal Sorcerer.
        assert_eq!(
            runner.state().stack.len(),
            1,
            "Myrel's attack trigger must fire"
        );
        runner.act(GameAction::PassPriority).expect("P0 pass");
        assert_eq!(runner.state().priority_player, P1);
        assert!(runner.act(cast_action(&runner, p1_bolt)).is_err());
        assert!(runner.act(activate_action(p1_sorcerer, 0)).is_err());

        // Resolve trigger -> creates expected X 1/1 colorless Soldier artifact creature tokens!
        runner.act(GameAction::PassPriority).expect("P1 pass");
        let tokens: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .filter_map(|id| runner.state().objects.get(id))
            .filter(|obj| obj.is_token && obj.controller == P0)
            .collect();
        let expected_count = if with_extra_soldier { 2 } else { 1 };
        assert_eq!(
            tokens.len(),
            expected_count,
            "Myrel must create X={expected_count} Soldier tokens (with_extra_soldier={with_extra_soldier})"
        );
        for tok in tokens {
            assert_eq!(tok.power(Reader::Outside), Some(1));
            assert_eq!(tok.toughness(Reader::Outside), Some(1));
            assert!(tok.color.is_empty(), "Soldier tokens must be colorless");
            assert!(tok.card_types.core_types.contains(&CoreType::Artifact));
            assert!(tok.card_types.core_types.contains(&CoreType::Creature));
            assert!(tok.card_types.subtypes.iter().any(|st| st == "Soldier"));
        }
    }
}

/// CR 702.37c + CR 708.4 + CR 101.2: Yuriko's combat-phase casting lock blocks
/// every face-down casting entry point (`GameAction::PlayFaceDown` as well as
/// `GameAction::CastSpell` auto-routed or via `AlternativeCastChoice::FaceDown`)
/// and suppresses Priority preflight to `Actionless` without stranding the card
/// blanked in hand.
#[test]
fn yuriko_combat_lock_blocks_all_face_down_cast_actions_for_willbender() {
    let db = shared_card_db().expect("integration card fixture must load");

    // Unlocked scenario: Leyline of Anticipation (grants flash) + Willbender (Morph)
    // in hand during BeginCombat.
    let mut s_unlocked = GameScenario::new();
    s_unlocked.at_phase(Phase::BeginCombat);
    s_unlocked.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, db);
    let willbender = s_unlocked.add_real_card(P0, "Willbender", Zone::Hand, db);
    let mut unlocked = s_unlocked.build();
    unlocked.state_mut().turn_number = 2;
    set_priority_window(&mut unlocked, P0, Phase::BeginCombat, P0);
    let card_id = unlocked.state().objects[&willbender].card_id;

    let mut unlocked_3_state = unlocked.state().clone();
    for _ in 0..3 {
        unlocked_3_state.players[P0.0 as usize]
            .mana_pool
            .add(mana_unit(ManaType::Colorless));
    }
    let mut unlocked_3u_state = unlocked_3_state.clone();
    unlocked_3u_state.players[P0.0 as usize]
        .mana_pool
        .add(mana_unit(ManaType::Blue));

    // Unlocked controls: preflight is Actionable with PlayFaceDown announced and legal_actions offers CastSpell.
    let unlocked_preflight = keyword_priority_preflight_for_tests(&unlocked_3u_state);
    assert_eq!(
        unlocked_preflight.play_face_down, 1,
        "unlocked combat window with Leyline + Willbender must announce PlayFaceDown"
    );
    assert_eq!(
        unlocked_preflight.preflight,
        PriorityPreflightSummary::Actionable,
        "unlocked combat window with Leyline + Willbender must be Actionable"
    );
    assert!(
        legal_actions(&unlocked_3u_state).iter().any(
            |a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == willbender)
        ),
        "unlocked legal_actions must offer CastSpell for Willbender"
    );

    // Clone A ({3} colorless mana): GameAction::PlayFaceDown casts onto stack face down for {3}
    // and resolves onto the battlefield as a 2/2 face-down creature.
    let mut clone_a = GameRunner::from_state(unlocked_3_state.clone());
    assert_eq!(clone_a.state().players[P0.0 as usize].mana_pool.total(), 3);
    clone_a
        .act(GameAction::PlayFaceDown {
            object_id: willbender,
            card_id,
        })
        .expect("unlocked PlayFaceDown must succeed");
    {
        let obj = &clone_a.state().objects[&willbender];
        assert_eq!(obj.zone, Zone::Stack);
        assert_eq!(clone_a.state().stack.len(), 1);
        assert!(obj.face_down);
        assert!(obj.name.is_empty());
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert_eq!(clone_a.state().players[P0.0 as usize].mana_pool.total(), 0);
    }
    resolve_all(&mut clone_a);
    {
        let obj = &clone_a.state().objects[&willbender];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(obj.face_down);
        assert!(obj.name.is_empty());
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
    }

    // Clone B ({3} colorless mana): GameAction::CastSpell auto-routes to face-down cast,
    // puts Willbender on the stack face down, deducts {3}, and resolves onto the battlefield.
    let mut clone_b = GameRunner::from_state(unlocked_3_state);
    assert_eq!(clone_b.state().players[P0.0 as usize].mana_pool.total(), 3);
    clone_b
        .act(GameAction::CastSpell {
            object_id: willbender,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("unlocked CastSpell with only {3} must auto-route to face-down cast");
    {
        let obj = &clone_b.state().objects[&willbender];
        assert_eq!(obj.zone, Zone::Stack);
        assert_eq!(clone_b.state().stack.len(), 1);
        assert!(obj.face_down);
        assert!(obj.name.is_empty());
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert_eq!(clone_b.state().players[P0.0 as usize].mana_pool.total(), 0);
    }
    resolve_all(&mut clone_b);
    {
        let obj = &clone_b.state().objects[&willbender];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(obj.face_down);
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
    }

    // Clone C ({3}{U} mana): GameAction::CastSpell surfaces AlternativeCastChoice::FaceDown;
    // choosing Alternative casts face down for {3} (4 -> 1 mana) and resolves face down.
    let mut clone_c = GameRunner::from_state(unlocked_3u_state);
    assert_eq!(clone_c.state().players[P0.0 as usize].mana_pool.total(), 4);
    clone_c
        .act(GameAction::CastSpell {
            object_id: willbender,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("unlocked CastSpell with {3}{U} must open AlternativeCastChoice");
    assert!(
        matches!(
            clone_c.state().waiting_for,
            WaitingFor::AlternativeCastChoice {
                keyword: AlternativeCastKeyword::FaceDown,
                object_id,
                ..
            } if object_id == willbender
        ),
        "expected AlternativeCastChoice::FaceDown; got {:?}",
        clone_c.state().waiting_for
    );
    clone_c
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("choosing Alternative must cast Willbender face down");
    {
        let obj = &clone_c.state().objects[&willbender];
        assert_eq!(obj.zone, Zone::Stack);
        assert_eq!(clone_c.state().stack.len(), 1);
        assert!(obj.face_down);
        assert!(obj.name.is_empty());
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert_eq!(clone_c.state().players[P0.0 as usize].mana_pool.total(), 1);
    }
    resolve_all(&mut clone_c);
    {
        let obj = &clone_c.state().objects[&willbender];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(obj.face_down);
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
    }

    // Locked scenario: add printed Yuriko, Blade of the Mighty at Phase::BeginCombat with {3}{U}.
    let mut s_locked = GameScenario::new();
    s_locked.at_phase(Phase::BeginCombat);
    add_yuriko(&mut s_locked, P0);
    s_locked.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, db);
    let locked_willbender = s_locked.add_real_card(P0, "Willbender", Zone::Hand, db);
    let mut locked = s_locked.build();
    locked.state_mut().turn_number = 2;
    for _ in 0..3 {
        locked.state_mut().players[P0.0 as usize]
            .mana_pool
            .add(mana_unit(ManaType::Colorless));
    }
    locked.state_mut().players[P0.0 as usize]
        .mana_pool
        .add(mana_unit(ManaType::Blue));
    set_priority_window(&mut locked, P0, Phase::BeginCombat, P0);
    let locked_card_id = locked.state().objects[&locked_willbender].card_id;
    let locked_state = locked.state().clone();

    let locked_preflight = keyword_priority_preflight_for_tests(&locked_state);
    assert_eq!(
        locked_preflight.play_face_down, 0,
        "Yuriko's combat lock must omit PlayFaceDown announcements"
    );
    assert_eq!(
        locked_preflight.preflight,
        PriorityPreflightSummary::Actionless,
        "Yuriko's combat lock must suppress face-down casting preflight to Actionless"
    );
    let locked_legal = legal_actions(&locked_state);
    assert!(
        locked_legal.iter().all(|a| !matches!(
            a,
            GameAction::CastSpell { object_id, .. } | GameAction::PlayFaceDown { object_id, .. }
                if *object_id == locked_willbender
        )),
        "Yuriko's combat lock must omit CastSpell and PlayFaceDown for Willbender; got {locked_legal:?}"
    );

    let expected_msg = "A static ability prevents casting during this phase/turn";

    // Direct GameAction::PlayFaceDown must fail with the exact prohibition error and restore hand state.
    let mut locked_pfd = GameRunner::from_state(locked_state.clone());
    let pfd_err = locked_pfd
        .act(GameAction::PlayFaceDown {
            object_id: locked_willbender,
            card_id: locked_card_id,
        })
        .expect_err("Yuriko's combat lock must reject PlayFaceDown");
    assert!(
        matches!(pfd_err, EngineError::ActionNotAllowed(ref msg) if msg == expected_msg),
        "expected ActionNotAllowed({expected_msg:?}); got {pfd_err:?}"
    );
    {
        let obj = &locked_pfd.state().objects[&locked_willbender];
        assert_eq!(obj.zone, Zone::Hand);
        assert!(!obj.face_down);
        assert_eq!(obj.name, "Willbender");
        assert!(locked_pfd.state().stack.is_empty());
        assert_eq!(
            locked_pfd.state().players[P0.0 as usize].mana_pool.total(),
            4
        );
    }

    // GameAction::CastSpell must fail with the exact same prohibition error and leave hand untouched.
    let mut locked_cast = GameRunner::from_state(locked_state);
    let cast_err = locked_cast
        .act(GameAction::CastSpell {
            object_id: locked_willbender,
            card_id: locked_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect_err("Yuriko's combat lock must reject CastSpell");
    assert!(
        matches!(cast_err, EngineError::ActionNotAllowed(ref msg) if msg == expected_msg),
        "expected ActionNotAllowed({expected_msg:?}); got {cast_err:?}"
    );
    {
        let obj = &locked_cast.state().objects[&locked_willbender];
        assert_eq!(obj.zone, Zone::Hand);
        assert!(!obj.face_down);
        assert_eq!(obj.name, "Willbender");
        assert!(locked_cast.state().stack.is_empty());
        assert_eq!(
            locked_cast.state().players[P0.0 as usize].mana_pool.total(),
            4
        );
    }
}

/// CR 702.37c: Face-down priority preflight distinguishes `{3}` affordability from
/// insufficient mana in the same legal main-phase window using printed Willbender
/// (`{1}{U}`, Morph `{1}{U}`). With only colorless mana (`0`, `{2}`, `{3}`), normal
/// `{1}{U}` casting is unaffordable throughout, isolating the `{3}` face-down offer.
#[test]
fn willbender_face_down_preflight_distinguishes_three_mana_affordability() {
    let db = shared_card_db().expect("integration card fixture must load");

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let willbender = s.add_real_card(P0, "Willbender", Zone::Hand, db);
    let mut runner = s.build();
    runner.state_mut().turn_number = 2;
    set_priority_window(&mut runner, P0, Phase::PreCombatMain, P0);
    let card_id = runner.state().objects[&willbender].card_id;

    // 0 mana and {2} colorless mana: insufficient for {3} face-down (and lacking {U} for {1}{U}).
    // Preflight must omit PlayFaceDown and report Actionless (never IndeterminateReducerRejected).
    for colorless_mana in [0usize, 2] {
        let mut underfunded = runner.state().clone();
        for _ in 0..colorless_mana {
            underfunded.players[P0.0 as usize]
                .mana_pool
                .add(mana_unit(ManaType::Colorless));
        }
        let counts = keyword_priority_preflight_for_tests(&underfunded);
        assert_eq!(
            counts.play_face_down, 0,
            "with {colorless_mana} colorless mana, Willbender must not produce a PlayFaceDown preflight offer"
        );
        assert_eq!(
            counts.preflight,
            PriorityPreflightSummary::Actionless,
            "with {colorless_mana} colorless mana, priority preflight must be Actionless (not ReducerRejected)"
        );
        let actions = legal_actions(&underfunded);
        assert!(
            actions.iter().all(|a| !matches!(
                a,
                GameAction::CastSpell { object_id, .. } | GameAction::PlayFaceDown { object_id, .. }
                    if *object_id == willbender
            )),
            "with {colorless_mana} colorless mana, legal_actions must omit Willbender; got {actions:?}"
        );
    }

    // {3} colorless mana in the exact same legal window: normal {1}{U} is still unaffordable
    // without {U}, while CR 702.37c {3} face-down casting becomes feasible and actionable.
    let mut funded = runner.state().clone();
    for _ in 0..3 {
        funded.players[P0.0 as usize]
            .mana_pool
            .add(mana_unit(ManaType::Colorless));
    }
    let funded_counts = keyword_priority_preflight_for_tests(&funded);
    assert_eq!(
        funded_counts.play_face_down, 1,
        "with {{3}} colorless mana, Willbender must produce exactly 1 PlayFaceDown preflight offer"
    );
    assert_eq!(
        funded_counts.preflight,
        PriorityPreflightSummary::Actionable,
        "with {{3}} colorless mana, priority preflight must be Actionable"
    );

    // Submitting PlayFaceDown in that funded window casts Willbender face down onto the stack for {3}.
    let mut cast_runner = GameRunner::from_state(funded);
    cast_runner
        .act(GameAction::PlayFaceDown {
            object_id: willbender,
            card_id,
        })
        .expect("funded PlayFaceDown for Willbender must succeed");
    assert_eq!(cast_runner.state().objects[&willbender].zone, Zone::Stack);
    assert!(cast_runner.state().objects[&willbender].face_down);
    assert_eq!(
        cast_runner.state().players[P0.0 as usize].mana_pool.total(),
        0
    );
}
