//! Printed-card witnesses for resolution casts and elected timed cast grants.
//! CR 608.2g and CR 707.12 govern the resolution casts. CR 614.1a and
//! CR 400.7h govern the redirect on the spell cast through the grant.

use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization, WaitingFor};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

fn fixture() -> &'static CardDatabase {
    crate::support::shared_card_db().expect("load printed cards")
}

fn restore_with_printed_cards(save: &[u8]) -> GameRunner {
    use engine::game::printed_cards::{
        rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
    };

    let saved: PersistedGameState = serde_json::from_slice(save).expect("decode the save");
    let restored = saved
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("admit the save")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                fixture(),
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("restore the game with the printed card database");
    GameRunner::from_state(restored)
}

fn seed_mana(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaType]) {
    scenario.with_mana_pool(
        player,
        colors
            .iter()
            .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn select_trigger_target(runner: &mut GameRunner, target: Option<ObjectId>, excluded: &[ObjectId]) {
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected triggered ability targets, got {:?}",
            runner.state().waiting_for
        );
    };
    let legal_targets = &target_slots[selection.current_slot].legal_targets;
    for id in excluded {
        assert!(!legal_targets.contains(&TargetRef::Object(*id)));
    }
    let target = target.map(TargetRef::Object);
    if let Some(target) = &target {
        assert!(
            legal_targets.contains(target),
            "expected {target:?} in {legal_targets:?}"
        );
    }
    runner
        .act(GameAction::ChooseTarget { target })
        .expect("announce triggered ability's target");
}

fn answer_optional_cast(runner: &mut GameRunner, accept: bool) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "expected an optional cast offer, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answer optional cast offer");
}

fn waverider_offer() -> (GameRunner, ObjectId, ObjectId) {
    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(
        &mut scenario,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ],
    );
    seed_mana(
        &mut scenario,
        P1,
        &[ManaType::Colorless, ManaType::Blue, ManaType::Blue],
    );
    let waverider = scenario.add_real_card(P0, "Daring Waverider", Zone::Hand, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
    let lava_axe = scenario.add_real_card(P0, "Lava Axe", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Shock", Zone::Graveyard, db);
    let cancel = scenario.add_real_card(P1, "Cancel", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }

    let mut runner = scenario.build();
    runner.cast(waverider).commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&waverider].zone, Zone::Battlefield);
    // CR 115.1d: validate the triggered ability's mana-value restriction at announcement.
    select_trigger_target(&mut runner, Some(divination), &[lava_axe]);
    runner.resolve_top();
    (runner, divination, cancel)
}

#[test]
fn waverider_casts_divination_and_exiles_it_on_resolution() {
    let (mut runner, divination, _) = waverider_offer();
    answer_optional_cast(&mut runner, true);
    assert_eq!(runner.state().objects[&divination].zone, Zone::Stack);
    assert!(runner.state().players[0].hand.is_empty());
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&divination].zone, Zone::Exile);
    assert_eq!(runner.state().players[0].hand.len(), 2);
}

#[test]
fn waverider_cast_exiles_divination_when_countered() {
    let (mut runner, divination, cancel) = waverider_offer();
    answer_optional_cast(&mut runner, true);
    assert_eq!(runner.state().objects[&divination].zone, Zone::Stack);
    runner
        .act(GameAction::PassPriority)
        .expect("give opponent priority");
    runner.cast(cancel).target_object(divination).resolve();
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&cancel].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&divination].zone, Zone::Exile);
    assert!(
        runner.state().players[0].hand.is_empty(),
        "Divination was countered"
    );
}

#[test]
fn waverider_can_decline_the_cast() {
    let (mut runner, divination, _) = waverider_offer();
    answer_optional_cast(&mut runner, false);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&divination].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn bull_attack(target_original: bool) -> (GameRunner, ObjectId) {
    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bull = scenario.add_real_card(P0, "Renegade Bull", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bull, AttackTarget::Player(P1))])
        .expect("attack with Renegade Bull");
    select_trigger_target(&mut runner, target_original.then_some(bolt), &[]);
    runner.resolve_top();
    (runner, bolt)
}

fn answer_copy_cast(runner: &mut GameRunner, bolt: ObjectId, accept: bool) {
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    let WaitingFor::ChooseFromZoneChoice {
        cards,
        count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected optional copy cast, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards, &[bolt]);
    assert_eq!(*count, 1);
    assert!(*up_to);
    runner
        .act(GameAction::SelectCards {
            cards: if accept { vec![bolt] } else { vec![] },
        })
        .expect("choose whether to cast the copy");
}

#[test]
fn bull_exiles_original_and_casts_copy_without_mana() {
    let (mut runner, bolt) = bull_attack(true);
    answer_copy_cast(&mut runner, bolt, true);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target opponent with the free copy");
    assert!(
        runner.state().objects.values().any(|object| {
            object.zone == Zone::Stack && object.is_copy && object.name == "Lightning Bolt"
        }),
        "the free copy was cast"
    );
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert_eq!(runner.state().players[1].life, 17);
}

#[test]
fn bull_can_exile_the_original_and_decline_the_cast() {
    let (mut runner, bolt) = bull_attack(true);
    answer_copy_cast(&mut runner, bolt, false);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert_eq!(runner.state().players[1].life, 20);
}

#[test]
fn bull_can_choose_no_target_and_get_no_offer() {
    let (runner, bolt) = bull_attack(false);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
}

fn announce_spell(
    runner: &mut GameRunner,
    spell: ObjectId,
    payment_mode: engine::types::game_state::CastPaymentMode,
) -> Result<engine::types::game_state::ActionResult, engine::game::EngineError> {
    runner.act(GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode,
    })
}

// The historical export is the fixture authority for printed card data. Use
// the live parser for the changed abilities while retaining that printed face.

fn daredevil_grant() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Leave only white mana available after paying {1}{R} for Daredevil.
    seed_mana(
        &mut scenario,
        P0,
        &[ManaType::Colorless, ManaType::Red, ManaType::White],
    );
    seed_mana(
        &mut scenario,
        P1,
        &[ManaType::Colorless, ManaType::Blue, ManaType::Blue],
    );
    let daredevil = scenario.add_real_card(P0, "Dire Fleet Daredevil", Zone::Hand, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Graveyard, db);
    scenario.add_real_card(P1, "Shock", Zone::Graveyard, db);
    let cancel = scenario.add_real_card(P1, "Cancel", Zone::Hand, db);
    let island = scenario.add_real_card(P1, "Island", Zone::Library, db);
    let plains = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let mut runner = scenario.build();
    assert_eq!(runner.state().library_of(P1).front(), Some(&island));
    runner.cast(daredevil).commit();
    runner.advance_until_stack_empty();
    select_trigger_target(&mut runner, Some(bolt), &[]);
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    let pool = &runner.state().players[0].mana_pool;
    assert_eq!(pool.total(), 1);
    assert_eq!(
        pool.unit_at(0).expect("remaining mana").color,
        ManaType::White
    );
    (runner, bolt, cancel, plains)
}

#[test]
fn daredevil_casts_with_white_mana_and_exiles_the_spell() {
    let (mut runner, bolt, _, _) = daredevil_grant();
    runner.cast(bolt).target_player(P1).resolve();
    assert_eq!(runner.life(P1), 17);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
}

#[test]
fn daredevil_exiles_a_countered_spell() {
    let (mut runner, bolt, cancel, _) = daredevil_grant();
    runner.cast(bolt).target_player(P1).commit();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Stack);
    runner
        .act(GameAction::PassPriority)
        .expect("give opponent priority");
    runner.cast(cancel).target_object(bolt).resolve();
    assert_eq!(runner.state().objects[&cancel].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert_eq!(runner.life(P1), 20);
}

#[test]
fn daredevil_permission_expires_at_cleanup() {
    use engine::types::game_state::CastPaymentMode;

    let (mut runner, bolt, _, plains) = daredevil_grant();
    // CR 514.2: the timed permission ends in cleanup.
    let before = runner.state().turn_number;
    runner.advance_to_end_step();
    runner.advance_to_upkeep();
    assert!(runner.state().turn_number > before);
    // Reach a P0 priority window on P1's turn with white mana available.
    runner.advance_to_priority_window();
    runner
        .act(GameAction::PassPriority)
        .expect("give P0 priority");
    runner
        .act(GameAction::ActivateAbility {
            source_id: plains,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 can act and pay for the Bolt under a valid grant");
    assert!(announce_spell(&mut runner, bolt, CastPaymentMode::Auto).is_err());
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(runner.state().objects[&bolt].casting_permissions.is_empty());
}

struct BriefingGame {
    runner: GameRunner,
    jab: ObjectId,
    discard: ObjectId,
    mountain: ObjectId,
    pull: ObjectId,
    shock: ObjectId,
    briefing: ObjectId,
    ark: Option<ObjectId>,
}

fn mission_briefing_setup(mut scenario: GameScenario, plain_grant: bool) -> BriefingGame {
    let db = fixture();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(&mut scenario, P0, &[ManaType::Blue, ManaType::Blue]);
    let briefing = scenario.add_real_card(P0, "Mission Briefing", Zone::Hand, db);
    let discard = scenario.add_real_card(P0, "Island", Zone::Hand, db);
    scenario.add_real_card(P0, "Island", Zone::Hand, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db);
    scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let ark =
        plain_grant.then(|| scenario.add_real_card(P0, "Ark of Hunger", Zone::Battlefield, db));
    let jab = scenario.add_real_card(
        P0,
        "Flame Jab",
        if plain_grant {
            Zone::Library
        } else {
            Zone::Graveyard
        },
        db,
    );
    let first = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let second = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    if let Some(ark) = ark {
        assert_eq!(runner.state().library_of(P0).front(), Some(&jab));
        let abilities = &runner.state().objects[&ark].abilities;
        let mill = abilities
            .iter()
            .position(|ability| {
                matches!(
                    ability.effect.as_ref(),
                    engine::types::ability::Effect::Mill { .. }
                )
            })
            .expect("printed Ark of Hunger has its activated mill ability");
        runner.activate(ark, mill).resolve();
        assert_eq!(runner.state().objects[&jab].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&jab].casting_permissions.len(), 1);
    }
    assert_eq!(runner.state().library_of(P0).front(), Some(&first));
    assert_eq!(runner.state().library_of(P0).get(1), Some(&second));
    BriefingGame {
        runner,
        jab,
        discard,
        mountain,
        pull,
        shock,
        briefing,
        ark,
    }
}

fn choose_briefing_card(runner: &mut GameRunner, card: ObjectId) {
    let WaitingFor::SurveilChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Mission Briefing did not reach surveil: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.len(), 2);
    let cards = cards.clone();
    runner
        .act(GameAction::SelectCards { cards })
        .expect("keep both cards on top");
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Mission Briefing did not offer the graveyard choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert!(cards.contains(&card));
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("choose the card to grant");
}

fn mission_briefing_grant(plain_grant: bool) -> BriefingGame {
    let mut game = mission_briefing_setup(GameScenario::new(), plain_grant);
    announce_spell(&mut game.runner, game.briefing, Default::default())
        .expect("cast Mission Briefing");
    game.runner.advance_until_stack_empty();
    choose_briefing_card(&mut game.runner, game.jab);
    game.runner.advance_until_stack_empty();
    assert!(game.runner.state().stack.is_empty());
    assert_eq!(
        game.runner.state().objects[&game.briefing].zone,
        Zone::Graveyard
    );
    game
}

fn mission_briefing_with_twincast() -> (BriefingGame, ObjectId) {
    let mut scenario = GameScenario::new();
    seed_mana(&mut scenario, P0, &[ManaType::Blue, ManaType::Blue]);
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, fixture());
    let game = mission_briefing_setup(scenario, false);
    (game, twincast)
}

fn resolve_top_spell(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(spell)
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner.pass_holding_team().expect("first pass");
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(spell)
    );
    runner.pass_holding_team().expect("second pass")
}

fn twincast_copy(runner: &mut GameRunner, twincast: ObjectId, original: ObjectId) -> ObjectId {
    let _ = runner.cast(twincast).target_object(original).commit();
    resolve_top_spell(runner, twincast)
        .iter()
        .find_map(|event| match event {
            GameEvent::SpellCopied {
                object_id,
                original_id,
                ..
            } if *original_id == original => Some(*object_id),
            _ => None,
        })
        .expect("Twincast copied the intended spell")
}

enum JabRoute {
    Briefing,
    Ark,
    Retrace,
}

fn elect_flame_jab(game: &mut BriefingGame, route: JabRoute, manual: bool) {
    use engine::types::game_state::{CastPaymentMode, CastingVariant};

    let mode = if manual {
        CastPaymentMode::Manual
    } else {
        CastPaymentMode::Auto
    };
    announce_spell(&mut game.runner, game.jab, mode).expect("announce the granted Flame Jab");
    let WaitingFor::CastingVariantChoice { options, .. } = &game.runner.state().waiting_for else {
        panic!(
            "expected distinct cast methods, got {:?}",
            game.runner.state().waiting_for
        );
    };
    let retrace = options
        .iter()
        .position(|option| option.variant == CastingVariant::Retrace)
        .expect("the card's own Retrace method remains available");
    let grants = options
        .iter()
        .filter(|option| option.variant == CastingVariant::Normal)
        .count();
    assert_eq!(grants, 1 + usize::from(game.ark.is_some()));
    assert!(options[retrace].casting_permission_index.is_none());
    let index = match route {
        JabRoute::Briefing => options
            .iter()
            .position(|option| option.casting_permission_source == Some(game.briefing))
            .expect("Mission Briefing is a separate grant"),
        JabRoute::Ark => {
            let ark = game.ark.expect("Ark of Hunger granted its permission");
            options
                .iter()
                .position(|option| option.casting_permission_source == Some(ark))
                .expect("Ark of Hunger is a separate grant")
        }
        JabRoute::Retrace => retrace,
    };
    let expected_index = options[index].casting_permission_index;
    if index != retrace {
        assert!(expected_index.is_some());
        assert_eq!(
            options[index].mana_cost,
            engine::types::mana::ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Red],
                generic: 0,
            }
        );
    }
    game.runner
        .act(GameAction::ChooseCastingVariant { index })
        .expect("elect a cast method");
    assert!(matches!(
        game.runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    game.runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("Flame Jab targets the opponent");
    if manual {
        assert_eq!(
            game.runner
                .state()
                .pending_cast
                .as_ref()
                .expect("elected method is pending payment")
                .casting_permission_index,
            expected_index,
        );
    }
}

#[test]
fn mission_briefing_grant_and_retrace_are_separate_cast_methods() {
    let mut granted = mission_briefing_grant(false);
    elect_flame_jab(&mut granted, JabRoute::Briefing, false);
    assert_eq!(
        granted.runner.state().objects[&granted.jab].zone,
        Zone::Stack
    );
    granted.runner.advance_until_stack_empty();
    assert_eq!(granted.runner.life(P1), 19);
    assert!(granted.runner.state().objects[&granted.mountain].tapped);
    assert_eq!(
        granted.runner.state().objects[&granted.discard].zone,
        Zone::Hand
    );
    assert_eq!(
        granted.runner.state().objects[&granted.jab].zone,
        Zone::Exile
    );

    let mut retraced = mission_briefing_grant(false);
    elect_flame_jab(&mut retraced, JabRoute::Retrace, false);
    retraced
        .runner
        .act(GameAction::SelectCards {
            cards: vec![retraced.discard],
        })
        .expect("pay Retrace's additional land discard");
    retraced.runner.advance_until_stack_empty();
    assert_eq!(retraced.runner.life(P1), 19);
    assert!(retraced.runner.state().objects[&retraced.mountain].tapped);
    assert_eq!(
        retraced.runner.state().objects[&retraced.discard].zone,
        Zone::Graveyard
    );
    assert_eq!(
        retraced.runner.state().objects[&retraced.jab].zone,
        Zone::Graveyard
    );
}

#[test]
fn only_the_elected_object_grant_supplies_its_rider() {
    for (method, expected) in [
        (JabRoute::Briefing, Zone::Exile),
        (JabRoute::Ark, Zone::Graveyard),
    ] {
        let mut game = mission_briefing_grant(true);
        elect_flame_jab(&mut game, method, false);
        assert_eq!(game.runner.state().objects[&game.jab].zone, Zone::Stack);
        game.runner.advance_until_stack_empty();
        // Ark of Hunger also deals damage when the card leaves the graveyard.
        assert!(game.runner.life(P1) < 20);
        assert_eq!(game.runner.state().objects[&game.discard].zone, Zone::Hand);
        assert_eq!(game.runner.state().objects[&game.jab].zone, expected);
    }
}

#[test]
fn elected_rider_survives_saving_during_mana_payment() {
    use engine::types::game_state::CastPaymentMode;

    let mut game = mission_briefing_grant(false);
    elect_flame_jab(&mut game, JabRoute::Briefing, true);
    assert!(matches!(
        game.runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let saved = serde_json::to_vec(&PersistedGameState::capture(game.runner.state().clone()))
        .expect("serialize pending cast");
    let restored: PersistedGameState =
        serde_json::from_slice(&saved).expect("deserialize pending cast");
    let mut runner =
        GameRunner::from_state(restored.into_game_state().expect("restore pending cast"));
    runner
        .act(GameAction::ActivateAbility {
            source_id: game.mountain,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Mountain to pay the printed cost");
    runner
        .act(GameAction::PassPriority)
        .expect("finish payment");
    assert_eq!(runner.state().objects[&game.jab].zone, Zone::Stack);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 19);
    assert_eq!(runner.state().objects[&game.jab].zone, Zone::Exile);
}

#[test]
fn committed_graveyard_redirect_survives_card_database_restore() {
    let mut game = mission_briefing_grant(false);
    elect_flame_jab(&mut game, JabRoute::Briefing, false);
    assert_eq!(game.runner.state().objects[&game.jab].zone, Zone::Stack);
    assert!(matches!(
        game.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    let save = serde_json::to_vec(&PersistedGameState::capture(game.runner.state().clone()))
        .expect("save the committed Flame Jab");
    let mut runner = restore_with_printed_cards(&save);
    assert_eq!(runner.state().objects[&game.jab].zone, Zone::Stack);
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.life(P1), 19);
    // CR 400.7h + CR 608.2n: Mission Briefing finds the committed spell and redirects its move.
    assert_eq!(runner.state().objects[&game.jab].zone, Zone::Exile);
}

#[test]
fn twincast_copy_of_granted_flame_jab_goes_to_graveyard() {
    let (mut game, twincast) = mission_briefing_with_twincast();
    announce_spell(&mut game.runner, game.briefing, Default::default())
        .expect("cast Mission Briefing");
    resolve_top_spell(&mut game.runner, game.briefing);
    choose_briefing_card(&mut game.runner, game.jab);
    elect_flame_jab(&mut game, JabRoute::Briefing, false);

    let copy = twincast_copy(&mut game.runner, twincast, game.jab);
    assert!(matches!(
        game.runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, copy_id, .. } if copy_id == copy
    ));
    game.runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keep Flame Jab's target");

    // CR 707.2 + CR 707.10: the copy never acquired the original's cast-grant redirect.
    let events = resolve_top_spell(&mut game.runner, copy);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Graveyard, .. }
                if *object_id == copy
        )),
        "Flame Jab copy must move to the graveyard: {events:?}"
    );
    // CR 704.5e: the copy ceases to exist off the stack.
    assert!(!game.runner.state().objects.contains_key(&copy));
    assert_eq!(game.runner.state().objects[&game.jab].zone, Zone::Stack);
    assert_eq!(game.runner.life(P1), 19);

    // CR 400.7h: the spell that was cast using Mission Briefing still has its redirect.
    let events = resolve_top_spell(&mut game.runner, game.jab);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Exile, .. }
            if *object_id == game.jab
    )));
    assert_eq!(game.runner.state().objects[&game.jab].zone, Zone::Exile);
    assert_eq!(game.runner.life(P1), 18);
    assert!(game.runner.state().stack.is_empty());
    assert!(matches!(
        game.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn twincast_copy_of_mission_briefing_leaves_named_cast_option() {
    let (mut game, twincast) = mission_briefing_with_twincast();
    announce_spell(&mut game.runner, game.briefing, Default::default())
        .expect("cast Mission Briefing");
    let copy = twincast_copy(&mut game.runner, twincast, game.briefing);

    resolve_top_spell(&mut game.runner, copy);
    choose_briefing_card(&mut game.runner, game.jab);
    // CR 704.5e: the granting copy ceases to exist off the stack.
    assert!(!game.runner.state().objects.contains_key(&copy));
    resolve_top_spell(&mut game.runner, game.briefing);
    choose_briefing_card(&mut game.runner, twincast);
    assert!(game.runner.state().stack.is_empty());

    announce_spell(&mut game.runner, game.jab, Default::default()).expect("announce Flame Jab");
    let WaitingFor::CastingVariantChoice {
        player: P0,
        options,
        ..
    } = &game.runner.state().waiting_for
    else {
        panic!(
            "expected the grant and Retrace: {:?}",
            game.runner.state().waiting_for
        );
    };
    assert!(options
        .iter()
        .any(|option| { option.variant == engine::types::game_state::CastingVariant::Retrace }));
    let grant = options
        .iter()
        .find(|option| option.casting_permission_source == Some(copy))
        .expect("the copy's grant remains available");
    assert_eq!(
        grant.casting_permission_source_name.as_deref(),
        Some("Mission Briefing")
    );
}

#[test]
fn mission_briefing_replacement_is_stack_only_and_retires() {
    let mut game = mission_briefing_grant(false);
    elect_flame_jab(&mut game, JabRoute::Briefing, false);
    let jab = &game.runner.state().objects[&game.jab];
    assert_eq!(jab.zone, Zone::Stack);
    assert_eq!(jab.replacement_definitions.len(), 1);
    assert_eq!(
        jab.replacement_definitions[0].active_zones,
        vec![Zone::Stack]
    );
    game.runner.advance_until_stack_empty();
    let jab = &game.runner.state().objects[&game.jab];
    assert_eq!(jab.zone, Zone::Exile);
    assert!(jab.replacement_definitions.is_empty());
    game.runner
        .cast(game.pull)
        .target_object(game.jab)
        .resolve();
    assert_eq!(
        game.runner.state().objects[&game.pull].zone,
        Zone::Graveyard
    );
    assert_eq!(game.runner.state().objects[&game.jab].zone, Zone::Graveyard);
}

fn gearhulk_offer(mut scenario: GameScenario, db: &CardDatabase, instant: ObjectId) -> GameRunner {
    let gearhulk = scenario.add_real_card(P0, "Torrential Gearhulk", Zone::Hand, db);
    scenario.add_real_card(P0, "Shock", Zone::Graveyard, db);
    let mut runner = scenario.build();
    runner.cast(gearhulk).commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&gearhulk].zone, Zone::Battlefield);
    select_trigger_target(&mut runner, Some(instant), &[]);
    runner.resolve_top();
    runner
}

fn gearhulk_bolt_on_stack() -> (GameRunner, ObjectId, ObjectId) {
    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(
        &mut scenario,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Red,
        ],
    );
    seed_mana(&mut scenario, P1, &[ManaType::Colorless, ManaType::Blue]);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db);
    let remand = scenario.add_real_card(P1, "Remand", Zone::Hand, db);
    scenario.add_real_card(P1, "Island", Zone::Library, db);
    let mut runner = gearhulk_offer(scenario, db, bolt);
    answer_optional_cast(&mut runner, true);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("choose free Bolt's target");
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Stack);
    let redirects = &runner.state().objects[&bolt].replacement_definitions;
    assert_eq!(redirects.len(), 1);
    assert_eq!(
        redirects[0].purpose,
        Some(engine::types::ability::ReplacementPurpose::CastGrantedGraveyardRedirect)
    );
    (runner, bolt, remand)
}

#[test]
fn gearhulk_rider_is_retired_after_remand_and_does_not_follow_a_recast() {
    let (mut runner, bolt, remand) = gearhulk_bolt_on_stack();
    runner
        .state_mut()
        .objects
        .get_mut(&bolt)
        .unwrap()
        .replacement_definitions[0]
        .description = None;
    remand_gearhulk_bolt_and_recast(&mut runner, bolt, remand);
}

#[test]
fn loads_and_retires_a_legacy_committed_gearhulk_rider() {
    let (mut runner, bolt, remand) = gearhulk_bolt_on_stack();
    runner
        .state_mut()
        .objects
        .get_mut(&bolt)
        .unwrap()
        .replacement_definitions[0]
        .purpose = None;
    let rider = &mut runner
        .state_mut()
        .objects
        .get_mut(&bolt)
        .unwrap()
        .replacement_definitions[0];
    rider.origin = engine::types::ability::DefinitionOrigin::Characteristic;
    let save = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("save the committed cast");
    assert!(!save.contains("\"purpose\""));
    let restored: PersistedGameState = serde_json::from_str(&save).expect("load legacy save");
    let mut runner = GameRunner::from_state(restored.into_game_state().expect("restore the cast"));
    let card = &runner.state().objects[&bolt];
    assert_eq!(card.zone, Zone::Stack);
    assert_eq!(card.replacement_definitions.len(), 1);
    assert_eq!(
        card.replacement_definitions[0].purpose,
        Some(engine::types::ability::ReplacementPurpose::CastGrantedGraveyardRedirect)
    );
    assert!(card.replacement_definitions[0].is_resolution_installed());
    remand_gearhulk_bolt_and_recast(&mut runner, bolt, remand);
}

#[test]
fn released_gearhulk_rider_survives_card_database_restore() {
    let (mut runner, bolt, _) = gearhulk_bolt_on_stack();
    let rider = &mut runner
        .state_mut()
        .objects
        .get_mut(&bolt)
        .unwrap()
        .replacement_definitions[0];
    // v0.142.0 pushed this definition directly onto the spell's live list.
    rider.active_zones.clear();
    rider.purpose = None;
    rider.source_object = None;
    rider.origin = engine::types::ability::DefinitionOrigin::Characteristic;
    let save = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone()))
        .expect("save the committed cast");

    let mut restored = restore_with_printed_cards(&save);
    assert_eq!(restored.state().objects[&bolt].zone, Zone::Stack);
    resolve_top_spell(&mut restored, bolt);
    assert!(restored.state().stack.is_empty());
    assert_eq!(restored.life(P1), 17);
    // CR 400.7h + CR 608.2n: Gearhulk redirects the resolving Bolt to exile.
    assert_eq!(restored.state().objects[&bolt].zone, Zone::Exile);
}

fn remand_gearhulk_bolt_and_recast(runner: &mut GameRunner, bolt: ObjectId, remand: ObjectId) {
    runner
        .act(GameAction::PassPriority)
        .expect("give opponent priority");
    runner.cast(remand).target_object(bolt).resolve();
    let remanded = &runner.state().objects[&bolt];
    assert_eq!(remanded.zone, Zone::Hand);
    assert!(remanded.replacement_definitions.is_empty());
    assert_eq!(runner.life(P1), 20);

    runner.cast(bolt).target_player(P1).resolve();
    assert_eq!(runner.life(P1), 17);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
}

#[test]
fn cancel_gearhulk_cast_at_mandatory_additional_cost_leaves_no_rider() {
    use engine::types::game_state::PayCostKind;

    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(
        &mut scenario,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Red,
            ManaType::Red,
        ],
    );
    let sabotage = scenario.add_real_card(P0, "Incendiary Sabotage", Zone::Graveyard, db);
    let archaeomancer = scenario.add_real_card(P0, "Archaeomancer", Zone::Hand, db);
    let artifact = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let mut runner = gearhulk_offer(scenario, db, sabotage);
    answer_optional_cast(&mut runner, true);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "expected the mandatory sacrifice prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the offered cast");
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&sabotage].zone, Zone::Graveyard);
    assert!(runner.state().objects[&sabotage]
        .replacement_definitions
        .is_empty());
    assert_eq!(runner.state().objects[&artifact].zone, Zone::Battlefield);

    runner.cast(archaeomancer).commit();
    runner.advance_until_stack_empty();
    select_trigger_target(&mut runner, Some(sabotage), &[]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&sabotage].zone, Zone::Hand);
    runner.cast(sabotage).sacrifice_with(&[artifact]).resolve();
    assert_eq!(runner.state().objects[&artifact].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&sabotage].zone, Zone::Graveyard);
}

#[test]
fn nita_grants_a_foreign_spell_and_its_redirect() {
    use engine::types::game_state::CastPaymentMode;

    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(
        &mut scenario,
        P0,
        &[ManaType::Colorless, ManaType::Colorless, ManaType::White],
    );
    let nita = scenario.add_real_card(P0, "Nita, Forum Conciliator", Zone::Battlefield, db);
    let sacrifice = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Graveyard, db);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: nita,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Nita");
    for _ in 0..3 {
        match runner.state().waiting_for {
            WaitingFor::PayCost { .. } => runner
                .act(GameAction::SelectCards {
                    cards: vec![sacrifice],
                })
                .unwrap(),
            WaitingFor::TargetSelection { .. } => runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(bolt)),
                })
                .unwrap(),
            WaitingFor::Priority { .. } => break,
            ref other => panic!("unexpected Nita activation prompt: {other:?}"),
        };
    }
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&sacrifice].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    runner.cast(bolt).target_player(P1).resolve();
    assert_eq!(runner.life(P1), 17);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
}

#[test]
#[ignore = "existing Quintorius condition_wrong misparse leaves its linked card uncastable"]
fn quintorius_casts_a_linked_card_and_puts_it_on_the_bottom() {
    use engine::types::ability::CastingPermission;
    use engine::types::game_state::CastPaymentMode;

    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let quintorius = scenario.add_real_card(P0, "Quintorius, Loremaster", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Shock", Zone::Graveyard, db);
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let plains = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let top = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    runner.advance_to_end_step();
    select_trigger_target(&mut runner, Some(bolt), &[]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    let spirit = runner
        .state()
        .objects
        .values()
        .find(|object| {
            object.is_token && object.zone == Zone::Battlefield && object.name == "Spirit"
        })
        .expect("the exile trigger created its Spirit token")
        .id;

    for land in [mountain, plains, island] {
        runner
            .act(GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("float mana to activate Quintorius");
    }
    runner
        .activate(quintorius, 0)
        .pay_with(&[spirit])
        .target_object(bolt)
        .resolve();
    assert!(runner.state().stack.is_empty());
    assert_ne!(
        runner
            .state()
            .objects
            .get(&spirit)
            .map(|object| object.zone),
        Some(Zone::Battlefield)
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    let granted_card = &runner.state().objects[&bolt];
    assert_eq!(
        granted_card.zone,
        Zone::Exile,
        "the card should stay exiled until cast"
    );
    assert!(
        granted_card
            .casting_permissions
            .iter()
            .any(|permission| matches!(
                permission,
                CastingPermission::ExileWithAltCost {
                    granted_to: Some(P0),
                    ..
                }
            )),
        "the linked card should receive a free cast permission for P0: {:?}",
        granted_card.casting_permissions
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    announce_spell(&mut runner, bolt, CastPaymentMode::Auto)
        .expect("Quintorius's linked Bolt is castable during its controller's end step");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target the opponent with Bolt");
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 17);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Library);
    assert_eq!(runner.state().library_of(P0).front(), Some(&top));
    assert_eq!(runner.state().library_of(P0).back(), Some(&bolt));
}

#[test]
fn mission_briefing_keeps_sorcery_timing_and_does_not_redirect_other_spells() {
    use engine::types::game_state::CastPaymentMode;

    let mut game = mission_briefing_grant(false);
    game.runner.cast(game.shock).target_player(P1).commit();
    assert_eq!(game.runner.state().objects[&game.shock].zone, Zone::Stack);
    assert!(announce_spell(&mut game.runner, game.jab, CastPaymentMode::Auto).is_err());
    assert_eq!(game.runner.state().objects[&game.jab].zone, Zone::Graveyard);
    game.runner.advance_until_stack_empty();
    assert_eq!(game.runner.life(P1), 18);
    assert_eq!(
        game.runner.state().objects[&game.shock].zone,
        Zone::Graveyard
    );
    elect_flame_jab(&mut game, JabRoute::Briefing, false);
    game.runner.advance_until_stack_empty();
    assert_eq!(game.runner.life(P1), 17);
    assert_eq!(game.runner.state().objects[&game.jab].zone, Zone::Exile);
}

fn gearhulk_split_offer() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(
        &mut scenario,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
        ],
    );
    let split = scenario.add_real_card(P0, "Fire", Zone::Graveyard, db);
    let archaeomancer = scenario.add_real_card(P0, "Archaeomancer", Zone::Hand, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Island", Zone::Library, db);
    let mut runner = gearhulk_offer(scenario, db, split);
    answer_optional_cast(&mut runner, true);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ModalFaceChoice { object_id, .. } if object_id == split),
        "Gearhulk's offer must reach the split face choice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("elect the Ice half of Fire // Ice");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "Ice must reach its casting target prompt, got {:?}",
        runner.state().waiting_for
    );
    (runner, split, archaeomancer, bears)
}

fn cancel_gearhulk_split_cast(runner: &mut GameRunner, split: ObjectId) {
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the elected cast");
    assert!(runner.state().stack.is_empty());
    let card = &runner.state().objects[&split];
    assert_eq!(card.zone, Zone::Graveyard);
    assert!(card.replacement_definitions.is_empty());
}

#[test]
fn cancelling_a_gearhulk_granted_split_face_leaves_no_rider() {
    use engine::types::game_state::CastPaymentMode;

    let (mut runner, split, archaeomancer, bears) = gearhulk_split_offer();
    cancel_gearhulk_split_cast(&mut runner, split);

    runner.cast(archaeomancer).commit();
    runner.advance_until_stack_empty();
    select_trigger_target(&mut runner, Some(split), &[]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&split].zone, Zone::Hand);

    announce_spell(&mut runner, split, CastPaymentMode::Auto)
        .expect("announce Fire // Ice from hand");
    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("elect Ice with its printed mana cost");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("target Bears with Ice");
    runner.advance_until_stack_empty();
    assert!(runner.state().objects[&bears].tapped);
    assert_eq!(runner.state().objects[&split].zone, Zone::Graveyard);
}

#[test]
fn rejecting_an_illegal_target_after_a_gearhulk_face_election_leaves_no_rider() {
    let (mut runner, split, archaeomancer, _) = gearhulk_split_offer();
    assert!(
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(archaeomancer))
            })
            .is_err(),
        "Ice cannot target a creature card in hand"
    );
    assert!(runner.state().objects[&split]
        .replacement_definitions
        .is_empty());
    cancel_gearhulk_split_cast(&mut runner, split);
}

#[test]
fn a_gearhulk_granted_split_face_resolves_into_exile() {
    let (mut runner, split, _, bears) = gearhulk_split_offer();
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("target Bears with Ice");
    runner.advance_until_stack_empty();
    // CR 614.1a: the granted Ice resolves, and the rider sends it to exile.
    assert!(runner.state().objects[&bears].tapped);
    assert_eq!(runner.state().objects[&split].zone, Zone::Exile);
}

#[test]
fn ark_grant_casts_proteus_machine_face_down() {
    use engine::types::game_state::{CastPaymentMode, CastingVariant, StackEntryKind};

    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(&mut scenario, P0, &[ManaType::Colorless; 3]);
    let ark = scenario.add_real_card(P0, "Ark of Hunger", Zone::Battlefield, db);
    let card = scenario.add_real_card(P0, "Proteus Machine", Zone::Library, db);
    let mut runner = scenario.build();
    assert_eq!(runner.state().library_of(P0).front(), Some(&card));
    runner
        .activate(ark, 0)
        .resolve()
        .assert_zone(&[card], Zone::Graveyard);

    announce_spell(&mut runner, card, CastPaymentMode::Auto)
        .expect("announce the milled card from the graveyard");
    let WaitingFor::CastingVariantChoice {
        player,
        object_id,
        options,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Ark's face-up and face-down options");
    };
    assert_eq!((*player, *object_id), (P0, card));
    let (index, option) = options
        .iter()
        .enumerate()
        .find(|(_, option)| option.variant == CastingVariant::FaceDown)
        .expect("Ark grants the face-down cast");
    assert!(option.casting_permission_index.is_some());
    assert_eq!(option.casting_permission_source, Some(ark));
    // CR 702.37c: Morph can use Ark's zone permission and pays {3}.
    assert_eq!(option.mana_cost.mana_value(), 3);
    runner
        .act(GameAction::ChooseCastingVariant { index })
        .expect("cast face down using Ark's grant");
    assert_eq!(runner.state().objects[&card].zone, Zone::Stack);
    assert!(runner.state().objects[&card].face_down);
    assert!(matches!(
        runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == card)
            .map(|entry| &entry.kind),
        Some(StackEntryKind::Spell {
            casting_variant: CastingVariant::FaceDown,
            actual_mana_spent: 3,
            ..
        })
    ));

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&card].zone, Zone::Battlefield);
    assert!(runner.state().objects[&card].face_down);
}

#[test]
fn ark_grant_menu_does_not_name_the_departed_copy_as_mirage_mirror() {
    use engine::types::game_state::{CastPaymentMode, CastingVariant};

    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_mana(
        &mut scenario,
        P0,
        &[ManaType::Colorless, ManaType::Colorless, ManaType::Red],
    );
    seed_mana(&mut scenario, P1, &[ManaType::Colorless, ManaType::White]);
    let ark = scenario.add_real_card(P0, "Ark of Hunger", Zone::Battlefield, db);
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db);
    let jab = scenario.add_real_card(P0, "Flame Jab", Zone::Library, db);
    scenario.add_real_card(P0, "Mountain", Zone::Hand, db);
    let disenchant = scenario.add_real_card(P1, "Disenchant", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.activate(mirror, 0).target_object(ark).resolve();
    assert_eq!(runner.state().objects[&mirror].name, "Ark of Hunger");
    runner
        .act(GameAction::ActivateAbility {
            source_id: mirror,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the copy's mill ability");
    runner
        .pass_holding_team()
        .expect("pass priority to the opponent");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(disenchant).target_object(mirror).commit();
    resolve_top_spell(&mut runner, disenchant);
    // CR 400.7: the graveyard object is a new incarnation of the source.
    let departed = &runner.state().objects[&mirror];
    assert_eq!(departed.zone, Zone::Graveyard);
    assert_eq!(departed.name, "Mirage Mirror");
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&jab].zone, Zone::Graveyard);

    announce_spell(&mut runner, jab, CastPaymentMode::Auto)
        .expect("announce Flame Jab from the graveyard");
    let WaitingFor::CastingVariantChoice {
        player,
        object_id,
        options,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected the grant and Retrace options");
    };
    assert_eq!((*player, *object_id), (P0, jab));
    assert!(options
        .iter()
        .any(|option| option.variant == CastingVariant::Retrace));
    let grant = options
        .iter()
        .find(|option| option.variant == CastingVariant::Normal)
        .expect("the copy's grant survives its departure");
    assert!(grant.casting_permission_index.is_some());
    assert_eq!(grant.casting_permission_source, Some(mirror));
    assert!(
        matches!(
            grant.casting_permission_source_name.as_deref(),
            Some("Ark of Hunger") | None
        ),
        "attributed the grant to {:?}",
        grant.casting_permission_source_name
    );
}

#[test]
fn emry_graveyard_grant_offers_morph_cards_face_up_and_face_down() {
    use engine::types::game_state::{CastPaymentMode, CastingVariant, StackEntryKind};

    let db = fixture();
    for (name, printed_cost) in [("Proteus Machine", 3), ("Witness of the Ages", 6)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        seed_mana(&mut scenario, P0, &[ManaType::Colorless; 6]);
        let emry = scenario.add_real_card(P0, "Emry, Lurker of the Loch", Zone::Battlefield, db);
        let card = scenario.add_real_card(P0, name, Zone::Graveyard, db);
        let mut runner = scenario.build();
        runner.activate(emry, 0).target_object(card).resolve();

        announce_spell(&mut runner, card, CastPaymentMode::Auto)
            .expect("announce the artifact from the graveyard");
        let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
            panic!("expected face-up and face-down choices for {name}");
        };
        assert_eq!(options.len(), 2);
        let grant = options[0].casting_permission_index.expect("Emry's grant");
        for (variant, face_down, mana) in [
            (CastingVariant::Normal, false, printed_cost),
            (CastingVariant::FaceDown, true, 3),
        ] {
            let index = options
                .iter()
                .position(|option| option.variant == variant)
                .expect("casting method must be offered");
            assert_eq!(options[index].casting_permission_index, Some(grant));
            assert_eq!(options[index].casting_permission_source, Some(emry));
            assert_eq!(options[index].mana_cost.mana_value(), mana);
            let mut elected = GameRunner::from_state(runner.state().clone());
            elected
                .act(GameAction::ChooseCastingVariant { index })
                .expect("cast using Emry's grant");
            let spell = &elected.state().objects[&card];
            assert_eq!(spell.zone, Zone::Stack);
            assert_eq!(spell.face_down, face_down);
            assert!(matches!(
                &elected.state().stack.back().expect("spell on stack").kind,
                StackEntryKind::Spell { casting_variant, actual_mana_spent, .. }
                    if *casting_variant == variant && *actual_mana_spent == mana
            ));
            elected.advance_until_stack_empty();
            let permanent = &elected.state().objects[&card];
            assert_eq!(permanent.zone, Zone::Battlefield);
            assert_eq!(permanent.face_down, face_down);
        }
    }
}

#[test]
fn released_emry_and_escape_menu_is_answerable_after_restore() {
    use engine::types::game_state::{CastPaymentMode, CastingVariant, PayCostKind};
    use engine::types::zones::ExileCostSourceZone;

    let db = fixture();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emry = scenario.add_real_card(P0, "Emry, Lurker of the Loch", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db);
    let thopter = scenario.add_real_card(P0, "Ornithopter", Zone::Graveyard, db);
    let fodder = ["Island", "Forest", "Mountain"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db));
    let mut runner = scenario.build();
    runner.activate(emry, 0).target_object(thopter).resolve();
    announce_spell(&mut runner, thopter, CastPaymentMode::Auto)
        .expect("announce Ornithopter from the graveyard");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastingVariantChoice { object_id, .. } if object_id == thopter
    ));
    let mut save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("save the casting menu");
    let options = save["state"]["waiting_for"]["data"]["options"]
        .as_array_mut()
        .expect("saved options");
    assert_eq!(options.len(), 2);
    let normal = options
        .iter_mut()
        .find(|option| option["variant"] == "Normal")
        .and_then(serde_json::Value::as_object_mut)
        .expect("saved Normal option");
    // v0.142.0 wrote the Normal option without an object grant binding.
    assert!(normal.remove("casting_permission_index").is_some());
    for field in [
        "casting_permission_source",
        "casting_permission_source_name",
    ] {
        normal.remove(field);
    }
    let save = serde_json::to_vec(&save).expect("encode the released casting menu");

    for (variant, fodder_zone) in [
        (CastingVariant::Normal, Zone::Graveyard),
        (CastingVariant::Escape, Zone::Exile),
    ] {
        let mut restored = restore_with_printed_cards(&save);
        let WaitingFor::CastingVariantChoice { options, .. } = &restored.state().waiting_for else {
            panic!("expected the restored Normal and Escape menu");
        };
        assert_eq!(options.len(), 2);
        let index = options
            .iter()
            .position(|option| option.variant == variant)
            .expect("the restored menu offers the casting method");
        restored
            .act(GameAction::ChooseCastingVariant { index })
            .unwrap_or_else(|error| panic!("restored {variant:?} choice failed: {error}"));
        // CR 702.138a: Underworld Breach's alternative cost exiles three other
        // cards. Emry's Normal option pays only Ornithopter's printed cost.
        if variant == CastingVariant::Escape {
            assert!(matches!(
                restored.state().waiting_for,
                WaitingFor::PayCost {
                    kind: PayCostKind::ExileFromZone {
                        zone: ExileCostSourceZone::Graveyard
                    },
                    count: 3,
                    ..
                }
            ));
            restored
                .act(GameAction::SelectCards {
                    cards: fodder.to_vec(),
                })
                .expect("pay Escape's exile cost");
        }
        resolve_top_spell(&mut restored, thopter);
        assert_eq!(restored.state().objects[&thopter].zone, Zone::Battlefield);
        for id in fodder {
            assert_eq!(restored.state().objects[&id].zone, fodder_zone);
        }
    }
}

#[test]
fn rejecting_resulting_mana_value_withdraws_a_legacy_tentative_rider() {
    use engine::types::ability::{
        CastPermissionConstraint, CastingPermission, Comparator, PlayerScope, QuantityExpr,
        QuantityRef, ReplacementDefinition,
    };

    let (mut runner, split, _, bears) = gearhulk_split_offer();
    // Exercise the late CR 601.2e check with a dynamic limit. The chosen
    // target remains legal, and the limit is evaluated at finalization.
    let limit = Some(CastPermissionConstraint::ManaValue {
        comparator: Comparator::GT,
        value: QuantityExpr::Ref {
            qty: QuantityRef::LifeTotal {
                player: PlayerScope::Controller,
            },
        },
    });
    let card = runner.state_mut().objects.get_mut(&split).unwrap();
    let [CastingPermission::ExileWithAltCost {
        constraint,
        resolution_cleanup: Some(cleanup),
        ..
    }] = card.casting_permissions.as_mut_slice()
    else {
        panic!("expected the elected resolution cast permission");
    };
    *constraint = limit.clone();
    cleanup.face_policy.constraint = limit;

    // Older saves could have installed the redirect at face election,
    // without a purpose tag or a committed spell as its source.
    let legacy_rider: ReplacementDefinition = serde_json::from_value(serde_json::json!({
        "event": "Moved",
        "destination_zone": "Graveyard",
        "valid_card": { "type": "SelfRef" },
        "active_zones": ["Stack"],
        "execute": {
            "kind": "Spell",
            "effect": { "type": "ChangeZone", "target": { "type": "SelfRef" }, "destination": "Exile" }
        },
        "description": "CR 614.1a: if this spell would be put into its owner's graveyard, exile it instead."
    }))
    .expect("load the former replacement shape");
    card.replacement_definitions.push(legacy_rider);
    let card = &runner.state().objects[&split];
    assert_eq!(card.replacement_definitions.len(), 1);
    assert_eq!(card.replacement_definitions[0].purpose, None);
    assert_eq!(card.replacement_definitions[0].source_object, None);
    assert!(
        !runner.state().stack.is_empty(),
        "Ice must have been announced"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("accept the legal target and reject Ice at the resulting mana value check");

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(
        runner.state().stack.is_empty(),
        "rejection must unwind the announcement"
    );
    assert!(!runner.state().objects[&bears].tapped);
    let card = &runner.state().objects[&split];
    assert_eq!(card.zone, Zone::Graveyard);
    assert!(
        card.replacement_definitions.is_empty(),
        "resulting-mana-value rejection must withdraw the legacy tentative rider"
    );
}
