//! Fuse integration coverage against real split-card fixture data.
//!
//! `Breaking // Entering` is useful here because it exercises the real three
//! choices: Breaking, Entering, and the fused spell. Entering's target is
//! selected while casting, so it must already be in a graveyard; Breaking then
//! mills its independent library markers as the fused spell resolves.

use engine::ai_support::legal_actions;
use engine::game::casting::{current_casting_variant_choice_options, display_back_face_spell_cost};
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, CastingVariantFace, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

fn pool_units(mana: &[ManaType]) -> Vec<ManaUnit> {
    let dummy = ObjectId(0);
    mana.iter()
        .map(|m| ManaUnit::new(*m, dummy, false, vec![]))
        .collect()
}

fn assert_breaking_entering_identity(
    state: &engine::types::game_state::GameState,
    breaking: ObjectId,
) {
    let card = &state.objects[&breaking];
    assert_eq!(card.name, "Breaking");
    assert_eq!(
        card.back_face.as_ref().map(|face| face.name.as_str()),
        Some("Entering"),
        "the real database fixture must retain Entering as Breaking's split half"
    );
}

#[test]
fn hand_fuse_fused_left_combines_cost_characteristics_and_resolves_both_halves() {
    let db = load_db().expect("fuse runtime coverage requires the real card database");

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let breaking = scenario.add_real_card(P0, "Breaking", Zone::Hand, db);
    let reanimation_target = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let library_markers = [
        "Lightning Bolt",
        "Opt",
        "Divination",
        "Doom Blade",
        "Shock",
        "Unsummon",
        "Negate",
        "Cancel",
    ]
    .map(|name| scenario.add_real_card(P1, name, Zone::Library, db));
    scenario.with_mana_pool(
        P0,
        pool_units(&[
            ManaType::Blue,
            ManaType::Black,
            ManaType::Black,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert_breaking_entering_identity(runner.state(), breaking);

    let commit = runner
        .cast(breaking)
        .casting_variant(CastingVariant::Fuse)
        .target_player(P1)
        .target_object(reanimation_target)
        .commit();

    let selected = commit
        .selected_casting_variant()
        .expect("fuse should be selected through CastingVariantChoice");
    assert_eq!(selected.variant, CastingVariant::Fuse);
    assert_eq!(selected.face, CastingVariantFace::Left);
    assert_eq!(
        selected.mana_cost.mana_value(),
        8,
        "CR 702.102c: fused choice cost includes both halves"
    );

    let state = commit.state();
    assert_eq!(
        state.players[0].mana_pool.total(),
        0,
        "the exact fused cost should be paid before the spell reaches priority"
    );
    assert_eq!(state.stack.len(), 1, "fused spell should be on the stack");
    let stack_entry = state.stack.last().unwrap();
    let StackEntryKind::Spell {
        casting_variant,
        actual_mana_spent,
        ..
    } = &stack_entry.kind
    else {
        panic!("expected fused split card to be a spell stack entry");
    };
    assert_eq!(*casting_variant, CastingVariant::Fuse);
    assert_eq!(
        *actual_mana_spent, 8,
        "CR 702.102c: fused total cost includes both halves"
    );

    let stack_object = &state.objects[&stack_entry.source_id];
    assert!(stack_object
        .card_types
        .core_types
        .contains(&CoreType::Sorcery));
    assert!(stack_object.color.contains(&ManaColor::Blue));
    assert!(stack_object.color.contains(&ManaColor::Black));
    assert!(stack_object.color.contains(&ManaColor::Red));
    assert_eq!(
        stack_object.zone,
        Zone::Stack,
        "CR 702.102b + CR 709.4d: fused characteristics must be visible on stack"
    );
    assert_eq!(
        state.objects[&reanimation_target].zone,
        Zone::Graveyard,
        "Entering's target must be legal when the fused spell is cast"
    );
    let outcome = commit.resolve();

    // CR 608.2c + CR 702.102d: Breaking mills its eight markers, then Entering
    // returns the creature card that was legally targeted during casting.
    outcome.assert_zone(&library_markers, Zone::Graveyard);
    outcome.assert_zone(&[reanimation_target], Zone::Battlefield);
    assert_eq!(outcome.state().objects[&reanimation_target].controller, P0);
    outcome.assert_zone(&[breaking], Zone::Graveyard);
}

#[test]
fn hand_fuse_normal_left_casts_only_breaking() {
    let db = load_db().expect("fuse runtime coverage requires the real card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let breaking = scenario.add_real_card(P0, "Breaking", Zone::Hand, db);
    let library_markers = [
        "Lightning Bolt",
        "Opt",
        "Divination",
        "Doom Blade",
        "Shock",
        "Unsummon",
        "Negate",
        "Cancel",
    ]
    .map(|name| scenario.add_real_card(P1, name, Zone::Library, db));
    scenario.with_mana_pool(P0, pool_units(&[ManaType::Blue, ManaType::Black]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert_breaking_entering_identity(runner.state(), breaking);

    let outcome = runner
        .cast(breaking)
        .casting_variant_face(CastingVariant::Normal, CastingVariantFace::Left)
        .target_player(P1)
        .resolve();
    outcome.assert_zone(&[breaking], Zone::Graveyard);
    outcome.assert_zone(&library_markers, Zone::Graveyard);
    assert_eq!(outcome.state().players[1].graveyard.len(), 8);
}

#[test]
fn hand_fuse_normal_right_casts_only_entering_with_preexisting_graveyard_creature() {
    let db = load_db().expect("fuse runtime coverage requires the real card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let breaking = scenario.add_real_card(P0, "Breaking", Zone::Hand, db);
    let creature = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    scenario.with_mana_pool(
        P0,
        pool_units(&[
            ManaType::Black,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert_breaking_entering_identity(runner.state(), breaking);

    let outcome = runner
        .cast(breaking)
        .casting_variant_face(CastingVariant::Normal, CastingVariantFace::Right)
        .target_object(creature)
        .resolve();
    outcome.assert_zone(&[creature], Zone::Battlefield);
    assert_eq!(outcome.state().objects[&creature].controller, P0);
    outcome.assert_zone(&[breaking], Zone::Graveyard);
}

/// Regression for PR #3687 review: spell//spell split cards with Fuse cast from hand
/// must keep the `CastingVariant::Fuse` prompt — not the Life // Death ModalFaceChoice path.
#[test]
fn fuse_split_card_uses_casting_variant_choice_not_modal_face_choice() {
    let db = load_db().expect("fuse runtime coverage requires the real card database");

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let breaking = scenario.add_real_card(P0, "Breaking", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        pool_units(&[ManaType::Blue, ManaType::Black, ManaType::Red]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&breaking].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: breaking,
            card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("CastSpell Breaking");

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ),
        "Fuse split cards in hand must not use ModalFaceChoice; got {:?}",
        runner.state().waiting_for
    );
}

fn cast_action(runner: &GameRunner, object_id: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id,
        card_id: runner.state().objects[&object_id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn announce_half_choice(runner: &mut GameRunner, action: GameAction, card: ObjectId) {
    runner.act(action).expect("split card announcement");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { player: P0, object_id, .. } if object_id == card
        ),
        "expected a half prompt for {card:?}, got {:?}",
        runner.state().waiting_for
    );
}

fn choose_half(runner: &mut GameRunner, back_face: bool) {
    runner
        .act(GameAction::ChooseModalFace { back_face })
        .expect("choose split half");
}

fn past_in_flames_board(mana: &[ManaType]) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let db = load_db().expect("fuse runtime coverage requires the real card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let past = scenario.add_real_card(P0, "Past in Flames", Zone::Hand, db);
    let wear = scenario.add_real_card(P0, "Wear", Zone::Graveyard, db);
    let hand = scenario.add_real_card(P0, "Wear", Zone::Hand, db);
    let ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    let seal = scenario.add_real_card(P1, "Seal of Cleansing", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        pool_units(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Red,
        ]),
    );
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
        .cast(past)
        .resolve()
        .assert_zone(&[past], Zone::Graveyard);
    for unit in pool_units(mana) {
        let _ = runner.state_mut().add_mana_to_pool(P0, unit);
    }
    (runner, wear, hand, ring, seal)
}

#[test]
fn outside_hand_fuse_flashback_offers_the_affordable_second_half() {
    let (mut runner, wear, _, _, seal) = past_in_flames_board(&[ManaType::White]);
    let action = cast_action(&runner, wear);
    // CR 709.3a: Tear can be cast even though Wear cannot be paid for.
    assert!(
        legal_actions(runner.state()).contains(&action),
        "Tear should be listed with only white mana"
    );
    announce_half_choice(&mut runner, action, wear);
    choose_half(&mut runner, true);
    // CR 709.3b: only Tear is on the stack.
    assert_eq!(runner.stack_names(), ["Tear"]);
    runner.advance_until_stack_empty();
    // CR 701.8a / CR 702.34a: Tear destroys the Seal and flashback exiles the card.
    assert_eq!(runner.state().objects[&seal].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&wear].zone, Zone::Exile);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

#[test]
fn outside_hand_fuse_flashback_offers_both_halves_at_their_own_costs() {
    let (mut control, wear, hand, ring, seal) =
        past_in_flames_board(&[ManaType::Colorless, ManaType::Red, ManaType::White]);
    let action = cast_action(&control, hand);
    // CR 702.102a: the same mana and targets allow fuse when casting from hand.
    let graveyard_game = control.state().clone();
    control
        .act(action)
        .expect("announce Wear // Tear from hand");
    assert!(matches!(
        &control.state().waiting_for,
        WaitingFor::CastingVariantChoice { object_id, options, .. }
            if *object_id == hand && options.iter().any(|option| option.variant == CastingVariant::Fuse)
    ));

    for (back_face, name, target, leftover) in [
        (true, "Tear", seal, [1, 1, 0]),
        (false, "Wear", ring, [0, 0, 1]),
    ] {
        let mut runner = GameRunner::from_state(graveyard_game.clone());
        let action = cast_action(&runner, wear);
        announce_half_choice(&mut runner, action, wear);
        let mut halves: Vec<_> = legal_actions(runner.state())
            .into_iter()
            .filter_map(|action| match action {
                GameAction::ChooseModalFace { back_face } => Some(back_face),
                _ => None,
            })
            .collect();
        halves.sort_unstable();
        assert_eq!(halves, [false, true]);
        assert!(
            !current_casting_variant_choice_options(runner.state(), P0, wear)
                .iter()
                .any(|option| option.variant == CastingVariant::Fuse)
        );
        choose_half(&mut runner, back_face);
        assert_eq!(runner.stack_names(), [name]);
        let pool = &runner.state().players[0].mana_pool;
        assert_eq!(
            [ManaType::Colorless, ManaType::Red, ManaType::White]
                .map(|mana| pool.count_color(mana)),
            leftover,
        );
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&target].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&wear].zone, Zone::Exile);
    }
}

#[test]
fn outside_hand_fuse_snapcaster_grants_flashback_to_burn() {
    let db = load_db().expect("fuse runtime coverage requires the real card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let snapcaster = scenario.add_real_card(P0, "Snapcaster Mage", Zone::Hand, db);
    let turn = scenario.add_real_card(P0, "Turn", Zone::Graveyard, db);
    scenario.with_mana_pool(P0, pool_units(&[ManaType::Colorless, ManaType::Blue]));
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
        .cast(snapcaster)
        .target_object(turn)
        .resolve()
        .assert_zone(&[snapcaster], Zone::Battlefield);
    for unit in pool_units(&[ManaType::Colorless, ManaType::Red]) {
        let _ = runner.state_mut().add_mana_to_pool(P0, unit);
    }
    let action = cast_action(&runner, turn);
    assert!(
        legal_actions(runner.state()).contains(&action),
        "Burn should be listed with one colorless and one red mana"
    );
    announce_half_choice(&mut runner, action, turn);
    choose_half(&mut runner, true);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target opponent with Burn");
    assert_eq!(runner.stack_names(), ["Burn"]);
    assert_eq!(runner.life(P1), 20);
    runner.advance_until_stack_empty();
    // CR 120.3a / CR 702.34a: Burn deals two damage and flashback exiles the card.
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.state().objects[&turn].zone, Zone::Exile);
}

#[test]
fn outside_hand_fuse_other_permissions_offer_the_second_half() {
    let db = load_db().expect("fuse runtime coverage requires the real card database");
    let mut missing = Vec::new();
    for (source, source_zone, wear_zone, final_zone) in [
        (
            "Underworld Breach",
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Graveyard,
        ),
        (
            "Kess, Dissident Mage",
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Exile,
        ),
        (
            "Reckless Impulse",
            Zone::Hand,
            Zone::Library,
            Zone::Graveyard,
        ),
        (
            "Future Sight",
            Zone::Battlefield,
            Zone::Library,
            Zone::Graveyard,
        ),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let permission = scenario.add_real_card(P0, source, source_zone, db);
        let wear = scenario.add_real_card(P0, "Wear", wear_zone, db);
        let seal = scenario.add_real_card(P1, "Seal of Cleansing", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
        let fodder = (source == "Underworld Breach").then(|| {
            ["Island", "Forest", "Mountain"]
                .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db))
        });
        let impulse = source_zone == Zone::Hand;
        if impulse {
            scenario.add_real_card(P0, "Island", Zone::Library, db);
        }
        let mana = if impulse {
            &[ManaType::Colorless, ManaType::Red, ManaType::White][..]
        } else {
            &[ManaType::White]
        };
        scenario.with_mana_pool(P0, pool_units(mana));
        let mut runner = scenario.build();
        rehydrate_game_from_card_db(runner.state_mut(), db);
        if impulse {
            runner
                .cast(permission)
                .resolve()
                .assert_zone(&[wear], Zone::Exile);
        }

        let action = cast_action(&runner, wear);
        if !legal_actions(runner.state()).contains(&action) {
            missing.push(source);
            continue;
        }
        // With this mana the fused spell could be paid for, as the hand control in the
        // flashback test shows.
        for unit in pool_units(&[ManaType::Colorless, ManaType::Red]) {
            let _ = runner.state_mut().add_mana_to_pool(P0, unit);
        }
        announce_half_choice(&mut runner, action, wear);
        assert!(
            !current_casting_variant_choice_options(runner.state(), P0, wear)
                .iter()
                .any(|option| option.variant == CastingVariant::Fuse),
            "{source}"
        );
        choose_half(&mut runner, true);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(seal)),
                })
                .expect("target Seal of Cleansing with Tear");
        }
        if let Some(fodder) = fodder {
            // CR 702.138a: pay the escape cost by exiling the three other cards.
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
                "expected escape payment, got {:?}",
                runner.state().waiting_for
            );
            runner
                .act(GameAction::SelectCards {
                    cards: fodder.to_vec(),
                })
                .expect("pay escape cost");
            assert!(fodder
                .iter()
                .all(|id| runner.state().objects[id].zone == Zone::Exile));
        }
        assert_eq!(runner.stack_names(), ["Tear"], "{source}");
        runner.advance_until_stack_empty();
        // CR 608.2n: the resolved instant goes to the graveyard unless Kess exiles it.
        assert_eq!(runner.state().objects[&wear].zone, final_zone, "{source}");
        assert_eq!(
            runner.state().objects[&seal].zone,
            Zone::Graveyard,
            "{source}"
        );
    }
    assert!(
        missing.is_empty(),
        "Tear should be listed under {missing:?}"
    );
}

#[test]
fn outside_hand_fuse_displays_the_granted_back_face_cost() {
    let (runner, wear, hand, _, _) =
        past_in_flames_board(&[ManaType::Colorless, ManaType::Red, ManaType::White]);
    assert_eq!(
        display_back_face_spell_cost(runner.state(), P0, wear),
        Some(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White]
        }),
        "Tear's flashback cost should be displayed in the graveyard"
    );
    assert_eq!(display_back_face_spell_cost(runner.state(), P0, hand), None);
}
