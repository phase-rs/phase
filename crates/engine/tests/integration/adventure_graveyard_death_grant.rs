//! CR 400.7e + CR 716.3a: the dies trigger finds the card in the graveyard
//! and lets its controller cast the Adventure as a spell from there.

use engine::ai_support::{legal_actions, validated_candidate_actions_for_semantic_owner};
use engine::database::card_db::CardDatabase;
use engine::game::casting::{
    display_spell_cost, for_each_structurally_selectable_alternate_spell_payload,
    has_potentially_authorizing_object_cast_permission,
    StructurallySelectableAlternateSpellPayload,
};
use engine::game::engine::apply;
use engine::game::keywords::stack_has_split_second;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CastingPermission, PlayFromExileProvenance};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, CastingVariant, PayCostKind, PersistedGameState,
    PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::path::Path;
use std::sync::OnceLock;

use crate::support::shared_card_db;

fn cards() -> &'static CardDatabase {
    static CARDS: OnceLock<CardDatabase> = OnceLock::new();
    CARDS.get_or_init(|| {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/graveyard_adventures_atomic.json");
        CardDatabase::from_mtgjson(&fixture).expect("parse both printed Adventure cards")
    })
}

fn cast_action(runner: &GameRunner, card: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: card,
        card_id: runner.state().objects[&card].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn pass_priority_round(runner: &mut GameRunner) {
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
}

fn printed_support_cards() -> &'static CardDatabase {
    shared_card_db().expect("committed integration card fixture")
}

fn pay_feeder_sacrifice(runner: &mut GameRunner, feeder: ObjectId, card: ObjectId) {
    let controller = runner.state().objects[&feeder].controller;
    apply(
        runner.state_mut(),
        controller,
        GameAction::ActivateAbility {
            source_id: feeder,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("activate Carrion Feeder");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PayCost { kind: PayCostKind::Sacrifice, choices, .. } if choices.contains(&card)
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("sacrifice the Adventure creature");
    assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
}

/// CR 602.2b + CR 603.3: the Feeder's sacrifice cost puts the death trigger
/// above its activation. Resolve both before proposing a sorcery-speed cast.
fn sacrifice(runner: &mut GameRunner, feeder: ObjectId, card: ObjectId) -> ObjectId {
    pay_feeder_sacrifice(runner, feeder, card);
    assert_eq!(runner.state().stack.len(), 2);
    let trigger = runner
        .state()
        .stack
        .last()
        .expect("death trigger on the stack");
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if source_id == card
    ));
    trigger.id
}

fn resolve_death_trigger(runner: &mut GameRunner, card: ObjectId, trigger_id: ObjectId) -> bool {
    let trigger = runner
        .state()
        .stack
        .last()
        .expect("death trigger still pending");
    assert_eq!(trigger.id, trigger_id);
    let controller = trigger.controller;
    runner
        .act(GameAction::PassPriority)
        .expect("first player passes");
    let mut trigger_resolution = runner
        .act(GameAction::PassPriority)
        .expect("resolve the trigger")
        .events;
    let prompted_before_fix = matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, source_id, .. }
            if player == controller && source_id == card
    );
    if prompted_before_fix {
        trigger_resolution.extend(
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("resolve the old death trigger prompt")
                .events,
        );
    }
    assert!(trigger_resolution.iter().any(|event| matches!(
        event, GameEvent::StackResolved { object_id, outcome: _ } if *object_id == trigger_id
    )));
    pass_priority_round(runner);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    prompted_before_fix
}

fn sacrifice_and_resolve(runner: &mut GameRunner, feeder: ObjectId, card: ObjectId) -> bool {
    let trigger_id = sacrifice(runner, feeder, card);
    resolve_death_trigger(runner, card, trigger_id)
}

fn exile_and_return(
    runner: &mut GameRunner,
    card: ObjectId,
    exile: ObjectId,
    return_to_graveyard: ObjectId,
    pending_trigger: Option<ObjectId>,
) {
    let incarnation = runner.state().objects[&card].incarnation;
    for (spell, destination) in [(exile, Zone::Exile), (return_to_graveyard, Zone::Graveyard)] {
        let committed = runner.cast(spell).target_object(card).commit();
        assert_eq!(committed.state().stack.last().unwrap().id, spell);
        pass_priority_round(runner);
        assert_eq!(runner.state().objects[&card].zone, destination);
        if let Some(trigger_id) = pending_trigger {
            assert_eq!(runner.state().stack.last().unwrap().id, trigger_id);
        }
    }
    assert_ne!(runner.state().objects[&card].incarnation, incarnation);
}

fn advance_to_main(runner: &mut GameRunner, turn: u32, active_player: PlayerId) {
    advance_to_turn_phase(runner, turn, active_player, Phase::PreCombatMain);
    assert!(runner.state().stack.is_empty());
}

fn advance_to_turn_phase(
    runner: &mut GameRunner,
    turn: u32,
    active_player: PlayerId,
    phase: Phase,
) {
    for _ in 0..64 {
        let state = runner.state();
        if state.turn_number == turn
            && state.active_player == active_player
            && state.phase == phase
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == active_player)
        {
            return;
        }
        let action = match state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::ChooseDrawStepOrder {
                player,
                ref candidates,
                ref ordered,
            } if state.phase == Phase::Draw => {
                // CR 121.2d + CR 805.6a: choose the leading seat to draw first.
                assert_eq!(player, state.active_player);
                assert_eq!(candidates, &[player, PlayerId(player.0 + 1)]);
                assert!(ordered.is_empty());
                GameAction::ChooseDrawStepPlayer { player }
            }
            ref other => panic!("unexpected prompt while advancing to turn {turn}: {other:?}"),
        };
        runner.act(action).expect("advance an ordinary turn");
    }
    panic!("never reached turn {turn} with {active_player:?} in {phase:?}");
}

fn offers_cast(runner: &GameRunner, card: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card),
    )
}

fn restore_saved_game(runner: &GameRunner) -> GameRunner {
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("serialize the running game");
    GameRunner::from_state(
        serde_json::from_str::<PersistedGameState>(&saved)
            .expect("decode the saved game")
            .prepare_for_restore(PersistedRestoreFinalization::Immediate)
            .expect("prepare restoration")
            .finalize_immediately()
            .expect("restore the saved game"),
    )
}

fn cast_adventure_and_resolve(
    runner: &mut GameRunner,
    card: ObjectId,
    adventure: &str,
    instant: bool,
    mana_spent: u32,
) {
    assert!(matches!(
        runner.act(cast_action(runner, card)).expect("start the Adventure cast").waiting_for,
        WaitingFor::CastOffer { player: P0, kind: CastOfferKind::Adventure { object_id, .. } }
            if object_id == card
    ));
    let adventure_face = GameAction::ChooseAdventureFace { creature: false };
    assert_eq!(legal_actions(runner.state()), vec![adventure_face.clone()]);
    let mut forged_face = GameRunner::from_state(runner.state().clone());
    assert!(forged_face
        .act(GameAction::ChooseAdventureFace { creature: true })
        .is_err());
    runner
        .act(adventure_face)
        .expect("announce the Adventure and pay");
    let stack = runner
        .state()
        .stack
        .last()
        .expect("paid Adventure on the stack");
    assert_eq!(stack.id, card);
    assert_eq!(stack.controller, P0);
    let spell = &runner.state().objects[&card];
    assert_eq!(spell.name, adventure);
    assert_eq!(spell.color, [ManaColor::Black]);
    // CR 716.3b: only the Adventure characteristics are on the stack.
    let spell_type = if instant {
        CoreType::Instant
    } else {
        CoreType::Sorcery
    };
    assert_eq!(spell.card_types.core_types, [spell_type]);
    assert!(matches!(
        stack.kind,
        StackEntryKind::Spell { casting_variant: CastingVariant::Adventure, actual_mana_spent, .. }
            if actual_mana_spent == mana_spent
    ));

    let hand_before = runner.state().players[0].hand.len();
    let life_before = runner.state().players[0].life;
    let battlefield_before = runner.state().battlefield.clone();
    pass_priority_round(runner);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 608.2c: observe each printed effect before recasting the creature.
    if instant {
        let added: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .filter(|id| !battlefield_before.contains(id))
            .collect();
        let [zombie] = added.as_slice() else {
            panic!("Gentleman's Rise creates exactly one permanent");
        };
        let token = &runner.state().objects[*zombie];
        assert!(token.is_token);
        assert_eq!(token.controller, P0);
        assert_eq!(token.color, [ManaColor::Black]);
        assert_eq!(token.card_types.core_types, [CoreType::Creature]);
        assert_eq!(token.card_types.subtypes, ["Zombie"]);
        assert_eq!(
            (
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
    } else {
        assert_eq!(runner.state().players[0].hand.len(), hand_before + 1);
        assert_eq!(runner.state().players[0].life, life_before - 1);
    }

    // CR 716.3d: resolving the Adventure exiles it with permission to recast
    // its permanent face.
    let exiled = &runner.state().objects[&card];
    assert_eq!(exiled.zone, Zone::Exile);
    assert!(exiled
        .casting_permissions
        .contains(&CastingPermission::AdventureCreature { granted_to: None }));
}

fn death_trigger_grants_adventure(creature: &str, adventure: &str, instant: bool, generic: u32) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 6]);
    }
    let card = scenario.add_real_card(P0, creature, Zone::Battlefield, cards());
    let same_name = scenario.add_real_card(P0, creature, Zone::Graveyard, cards());
    let support = printed_support_cards();
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    let exile = scenario.add_real_card(P0, "Coffin Purge", Zone::Hand, support);
    let return_to_graveyard = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, support);
    let stack_test = scenario.add_real_card(P0, "Revitalize", Zone::Hand, support);
    let lands: Vec<_> = [
        ManaColor::Black,
        ManaColor::Black,
        ManaColor::Black,
        ManaColor::White,
        ManaColor::Green,
    ]
    .into_iter()
    .map(|color| scenario.add_basic_land(P0, color))
    .collect();
    let mut runner = scenario.build();

    assert!(!offers_cast(&runner, card));
    assert!(!offers_cast(&runner, same_name));
    assert_eq!(runner.state().objects[&card].trigger_definitions.len(), 1);
    let trigger_id = sacrifice(&mut runner, feeder, card);
    if instant {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(offers_cast(&runner, stack_test));
        assert!(
            !offers_cast(&runner, card),
            "{creature}'s Adventure should be unavailable while its death trigger is on the stack"
        );
        let mut before_resolution = GameRunner::from_state(runner.state().clone());
        assert!(before_resolution
            .act(cast_action(&before_resolution, card))
            .is_err());
    }
    let mut moved_before_grant = GameRunner::from_state(runner.state().clone());
    let prompted_before_fix = resolve_death_trigger(&mut runner, card, trigger_id);
    assert!(
        offers_cast(&runner, card),
        "{creature}'s resolved death trigger should offer the Adventure from the graveyard"
    );
    assert!(
        !prompted_before_fix,
        "the grant resolves without asking whether to grant it"
    );
    assert!(!offers_cast(&runner, same_name));
    let mut forged = GameRunner::from_state(runner.state().clone());
    assert!(forged.act(cast_action(&forged, same_name)).is_err());

    let mut restored = restore_saved_game(&runner);
    assert!(offers_cast(&restored, card));
    cast_adventure_and_resolve(&mut restored, card, adventure, instant, 1 + generic);

    // CR 716.3a + CR 601.2f: The cost is the Adventure's even without mana.
    let printed_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic,
    };
    let mut unaffordable = GameRunner::from_state(runner.state().clone());
    for land in &lands {
        unaffordable
            .state_mut()
            .objects
            .get_mut(land)
            .unwrap()
            .tapped = true;
    }
    assert_eq!(
        display_spell_cost(unaffordable.state(), P0, card),
        Some(printed_cost)
    );
    assert!(!offers_cast(&unaffordable, card));
    assert!(has_potentially_authorizing_object_cast_permission(
        &unaffordable.state().objects[&card],
        P0
    ));
    let mut reaches_adventure = false;
    for_each_structurally_selectable_alternate_spell_payload(
        unaffordable.state(),
        P0,
        card,
        |payload| {
            reaches_adventure |= matches!(payload, StructurallySelectableAlternateSpellPayload::BackFace(face) if face.name == adventure);
        },
    );
    assert!(
        reaches_adventure,
        "structural checks can inspect the granted Adventure without mana"
    );

    // CR 400.7 + CR 400.7e: the original trigger can find only the object
    // that entered the graveyard on death, even before the grant exists.
    exile_and_return(
        &mut moved_before_grant,
        card,
        exile,
        return_to_graveyard,
        Some(trigger_id),
    );
    assert!(!resolve_death_trigger(
        &mut moved_before_grant,
        card,
        trigger_id
    ));
    assert!(!offers_cast(&moved_before_grant, card));
    assert!(moved_before_grant
        .act(cast_action(&moved_before_grant, card))
        .is_err());

    // CR 400.7: the same round trip ends a grant that already exists.
    let mut moved = restore_saved_game(&runner);
    assert!(offers_cast(&moved, card));
    exile_and_return(&mut moved, card, exile, return_to_graveyard, None);
    assert!(!offers_cast(&moved, card));
    assert!(moved.act(cast_action(&moved, card)).is_err());
    assert!(!has_potentially_authorizing_object_cast_permission(
        &moved.state().objects[&card],
        P0
    ));
    for_each_structurally_selectable_alternate_spell_payload(moved.state(), P0, card, |_| {
        panic!("expired grant contributed an alternate spell payload");
    });

    // CR 117.1a: During the main phase, only the instant may be cast
    // while an unrelated spell is on the stack.
    let mut response = GameRunner::from_state(runner.state().clone());
    response.cast(stack_test).commit();
    assert!(!response.state().stack.is_empty());
    assert_eq!(offers_cast(&response, card), instant);

    let grant_turn = runner.state().turn_number;
    advance_to_main(&mut runner, grant_turn + 1, P1);
    runner
        .act(GameAction::PassPriority)
        .expect("opponent passes to P0");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(offers_cast(&runner, card), instant);
    let mut cast = GameRunner::from_state(runner.state().clone());

    // CR 611.2a + CR 514.2: keep the permission through the next own
    // turn, then lose it if it was not used.
    advance_to_main(&mut runner, grant_turn + 2, P0);
    assert!(offers_cast(&runner, card));
    if !instant {
        cast = GameRunner::from_state(runner.state().clone());
    }
    advance_to_main(&mut runner, grant_turn + 3, P1);
    runner
        .act(GameAction::PassPriority)
        .expect("opponent passes to P0 after expiry");
    assert!(!offers_cast(&runner, card));
    advance_to_main(&mut runner, grant_turn + 4, P0);
    assert!(!offers_cast(&runner, card));
    assert!(runner.act(cast_action(&runner, card)).is_err());

    // Exercise the instant on the opponent's turn and the sorcery in the
    // next own main phase. CR 716.3a: the front-face action cannot use the grant.
    cast_adventure_and_resolve(&mut cast, card, adventure, instant, 1 + generic);
    assert_eq!(
        lands
            .iter()
            .filter(|id| cast.state().objects[id].tapped)
            .count() as u32,
        1 + generic
    );

    assert_eq!(cast.state().objects[&card].name, creature);
    if instant {
        advance_to_main(&mut cast, grant_turn + 2, P0);
    }
    assert!(offers_cast(&cast, card));
    cast.act(cast_action(&cast, card))
        .expect("cast the creature from exile");
    let permanent = cast.state().stack.last().expect("creature on the stack");
    assert_eq!(permanent.id, card);
    assert_eq!(
        cast.state().objects[&card].card_types.core_types,
        [CoreType::Creature]
    );
    assert!(matches!(
        permanent.kind,
        StackEntryKind::Spell {
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 2,
            ..
        }
    ));
    pass_priority_round(&mut cast);
    assert!(cast.state().stack.is_empty());
    assert!(matches!(
        cast.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(cast.state().objects[&card].zone, Zone::Battlefield);
    assert_eq!(cast.state().objects[&card].name, creature);
}

#[test]
fn mosswood_dreadknight_graveyard_adventure() {
    death_trigger_grants_adventure("Mosswood Dreadknight", "Dread Whispers", false, 1);
}

#[test]
fn hildibrand_manderville_graveyard_adventure() {
    death_trigger_grants_adventure("Hildibrand Manderville", "Gentleman's Rise", true, 2);
}

#[test]
fn split_second_blocks_a_direct_graveyard_adventure_cast() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 6]);
    }
    let card = scenario.add_real_card(P0, "Hildibrand Manderville", Zone::Battlefield, cards());
    let support = printed_support_cards();
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    let shock = scenario.add_real_card(P1, "Sudden Shock", Zone::Hand, support);
    let swamps: [_; 3] = std::array::from_fn(|_| scenario.add_basic_land(P0, ManaColor::Black));
    for _ in 0..2 {
        scenario.add_basic_land(P1, ManaColor::Red);
    }
    let mut runner = scenario.build();
    let grant_turn = runner.state().turn_number;
    assert!(!sacrifice_and_resolve(&mut runner, feeder, card));
    advance_to_main(&mut runner, grant_turn + 1, P1);

    runner.cast(shock).target_player(P0).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes with Sudden Shock on the stack");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(runner.state().stack.last().unwrap().id, shock);
    assert!(stack_has_split_second(runner.state()));
    assert!(swamps.iter().all(|id| !runner.state().objects[id].tapped));

    // CR 702.61a: both the offer and a direct submission must respect the live spell.
    assert!(!offers_cast(&runner, card));
    let mut blocked = GameRunner::from_state(runner.state().clone());
    let direct_cast = blocked.act(cast_action(&blocked, card));

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to resolve Sudden Shock");
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[0].life, 18);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes again after Sudden Shock resolves");
    assert!(offers_cast(&runner, card));
    cast_adventure_and_resolve(&mut runner, card, "Gentleman's Rise", true, 3);

    assert!(
        direct_cast.is_err(),
        "a direct CastSpell must reject Gentleman's Rise under Sudden Shock"
    );
}

fn reach_main_after_stasis_skips_untap(
    runner: &mut GameRunner,
    stasis: ObjectId,
    marker: ObjectId,
    grant_turn: u32,
) {
    advance_to_main(runner, grant_turn + 1, P1);
    advance_to_turn_phase(runner, grant_turn + 2, P0, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().turn_number, grant_turn + 2);
    assert!(
        runner.state().objects[&marker].tapped,
        "Stasis skipped untap"
    );
    assert!(matches!(
        runner.state().stack.last().unwrap().kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if source_id == stasis
    ));
    pass_priority_round(runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::UnlessPayment { player: P0, .. }
    ));
    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .expect("decline Stasis upkeep payment");
    assert_eq!(runner.state().objects[&stasis].zone, Zone::Graveyard);

    advance_to_main(runner, grant_turn + 2, P0);
}

#[test]
fn hildibrands_permission_expires_after_a_turn_with_no_untap_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 6]);
    }
    let card = scenario.add_real_card(P0, "Hildibrand Manderville", Zone::Battlefield, cards());
    let support = printed_support_cards();
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    let stasis = scenario.add_real_card(P0, "Stasis", Zone::Battlefield, support);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let marker = scenario.add_basic_land(P0, ManaColor::Blue);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&marker).unwrap().tapped = true;
    let grant_turn = runner.state().turn_number;

    assert!(!sacrifice_and_resolve(&mut runner, feeder, card));
    assert!(offers_cast(&runner, card));
    reach_main_after_stasis_skips_untap(&mut runner, stasis, marker, grant_turn);
    assert!(
        offers_cast(&runner, card),
        "the grant is live on the next own turn"
    );
    advance_to_main(&mut runner, grant_turn + 3, P1);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 gains priority");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(
        !offers_cast(&runner, card),
        "the grant expired at that turn's cleanup"
    );
    let action = cast_action(&runner, card);
    assert!(runner.act(action).is_err());
}

#[test]
fn impulse_and_adventure_permissions_expire_together_after_skipped_untap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Swamp"; 6]);
    let support = printed_support_cards();
    let card = scenario.add_real_card(P0, "Hildibrand Manderville", Zone::Battlefield, cards());
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    let stasis = scenario.add_real_card(P0, "Stasis", Zone::Battlefield, support);
    let impulse = scenario.add_real_card(P0, "Reckless Impulse", Zone::Hand, support);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, support);
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Library, support);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Swamp", Zone::Library, support);
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let marker = scenario.add_basic_land(P0, ManaColor::Blue);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&marker).unwrap().tapped = true;
    let grant_turn = runner.state().turn_number;

    assert!(!sacrifice_and_resolve(&mut runner, feeder, card));
    let exiled = runner.cast(impulse).resolve();
    exiled.assert_zone(&[bolt, mountain], Zone::Exile);
    assert!(matches!(
        exiled.final_waiting_for(),
        WaitingFor::Priority { player: P0 }
    ));
    reach_main_after_stasis_skips_untap(&mut runner, stasis, marker, grant_turn);

    // CR 611.2a + CR 614.10a: both grants last through the turn that occurred
    // even though its untap step was skipped. Spend them only in this branch.
    let mut live = GameRunner::from_state(runner.state().clone());
    assert!(offers_cast(&live, bolt));
    let paid = live.cast(bolt).target_player(P1).commit();
    assert!(paid.events().iter().any(|event| matches!(
        event,
        GameEvent::SpellCast { object_id, cast_mana_spent: Some(1), .. } if *object_id == bolt
    )));
    paid.resolve().assert_life_delta(P1, -3);
    assert!(offers_cast(&live, card));
    cast_adventure_and_resolve(&mut live, card, "Gentleman's Rise", true, 3);

    // CR 514.2: check both unused permissions at P0's first priority after cleanup.
    advance_to_turn_phase(&mut runner, grant_turn + 3, P1, Phase::Upkeep);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 gains priority");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    assert!(runner.act(cast_action(&runner, card)).is_err());
    assert!(
        runner.act(cast_action(&runner, bolt)).is_err(),
        "the unused Reckless Impulse permission expired at the same cleanup"
    );
}

fn sacrifice_on_shared_turn(runner: &mut GameRunner, feeder: ObjectId, card: ObjectId) {
    assert_eq!(runner.state().active_player, P0);
    let trigger = sacrifice(runner, feeder, card);
    assert_eq!(runner.state().stack.last().unwrap().controller, P1);
    runner.pass_holding_team().expect("grantee's team passes");
    assert_eq!(runner.state().stack.last().unwrap().id, trigger);
    let resolution = runner.pass_holding_team().expect("the other team passes");
    assert!(resolution.iter().any(|event| matches!(
        event, GameEvent::StackResolved { object_id, outcome: _ } if *object_id == trigger
    )));
    for _ in 0..2 {
        runner
            .pass_holding_team()
            .expect("resolve the Feeder activation");
    }
    assert!(runner.state().stack.is_empty());
}

#[test]
fn hildibrands_permission_expires_after_the_grantees_shared_turn() {
    let opposing_team = PlayerId(2);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, opposing_team, PlayerId(3)] {
        scenario.with_library_top(player, &["Swamp"; 6]);
    }
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_basic_land(player, ManaColor::Black);
        }
    }
    let card = scenario.add_real_card(P1, "Hildibrand Manderville", Zone::Battlefield, cards());
    let feeder = scenario.add_real_card(
        P1,
        "Carrion Feeder",
        Zone::Battlefield,
        printed_support_cards(),
    );
    let mut runner = scenario.build();
    let grant_turn = runner.state().turn_number;
    sacrifice_on_shared_turn(&mut runner, feeder, card);

    advance_to_main(&mut runner, grant_turn + 2, P0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    let action = cast_action(&runner, card);
    let mut teammate = runner.state().clone();
    assert!(apply(&mut teammate, P0, action.clone()).is_err());
    let mut during_turn = runner.state().clone();
    apply(&mut during_turn, P1, action).expect("P1 can cast on the next shared turn");
    assert!(matches!(
        during_turn.waiting_for,
        WaitingFor::CastOffer {
            player: P1,
            kind: CastOfferKind::Adventure { object_id, .. },
        } if object_id == card
    ));

    advance_to_main(&mut runner, grant_turn + 3, opposing_team);
    runner
        .pass_holding_team()
        .expect("the grantee's team gains priority");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    let action = cast_action(&runner, card);
    assert!(
        apply(runner.state_mut(), P1, action).is_err(),
        "the grant expired at the shared turn's cleanup"
    );
}

#[test]
fn mosswood_casts_adventure_as_the_second_seat_on_its_shared_turn() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, PlayerId(2), PlayerId(3)] {
        scenario.with_library_top(player, &["Swamp"; 6]);
    }
    let [p0_swamps, p1_swamps] = [P0, P1].map(|player| {
        [
            scenario.add_basic_land(player, ManaColor::Black),
            scenario.add_basic_land(player, ManaColor::Black),
        ]
    });
    let card = scenario.add_real_card(P1, "Mosswood Dreadknight", Zone::Battlefield, cards());
    let feeder = scenario.add_real_card(
        P1,
        "Carrion Feeder",
        Zone::Battlefield,
        printed_support_cards(),
    );
    let mut runner = scenario.build();
    let grant_turn = runner.state().turn_number;
    sacrifice_on_shared_turn(&mut runner, feeder, card);
    assert!(runner.state().players[1].graveyard.contains(&card));

    // CR 117.1a + CR 805.4 + CR 805.5a: it is P1's main phase too, but
    // team priority does not let P0 use P1's graveyard cast permission.
    advance_to_main(&mut runner, grant_turn + 2, P0);
    let action = cast_action(&runner, card);
    let mut teammate = runner.state().clone();
    assert!(p0_swamps.iter().all(|id| !teammate.objects[id].tapped));
    assert!(apply(&mut teammate, P0, action.clone()).is_err());
    let mut unused = GameRunner::from_state(runner.state().clone());
    assert!(p1_swamps
        .iter()
        .all(|id| !runner.state().objects[id].tapped));
    let offered = validated_candidate_actions_for_semantic_owner(runner.state(), P1)
        .iter()
        .any(|candidate| {
            matches!(candidate.action, GameAction::CastSpell { object_id, .. } if object_id == card)
        });
    let offer = apply(runner.state_mut(), P1, action)
        .expect("P1 can start casting Dread Whispers in their team's main phase")
        .waiting_for;
    assert!(offered, "P1 is also offered the Adventure cast");
    assert!(matches!(
        offer,
        WaitingFor::CastOffer { player: P1, kind: CastOfferKind::Adventure { object_id, .. } }
            if object_id == card
    ));
    runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("P1 chooses Dread Whispers and pays with two Swamps");
    let spell = runner
        .state()
        .stack
        .last()
        .expect("paid Adventure on the stack");
    assert_eq!(spell.id, card);
    assert_eq!(spell.controller, P1);
    assert_eq!(runner.state().objects[&card].name, "Dread Whispers");
    assert!(matches!(
        spell.kind,
        StackEntryKind::Spell {
            casting_variant: CastingVariant::Adventure,
            actual_mana_spent: 2,
            ..
        }
    ));
    assert!(p0_swamps
        .iter()
        .all(|id| !runner.state().objects[id].tapped));
    assert!(p1_swamps.iter().all(|id| runner.state().objects[id].tapped));

    runner.pass_holding_team().expect("first team passes");
    let resolution = runner.pass_holding_team().expect("resolve Dread Whispers");
    assert!(resolution
        .iter()
        .any(|event| matches!(event, GameEvent::CardDrawn { player_id: P1, .. })));
    assert!(resolution.iter().any(|event| matches!(
        event,
        GameEvent::LifeChanged {
            player_id: P1,
            amount: -1,
            ..
        }
    )));
    // CR 716.3d: the resolved Adventure goes to exile.
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    // CR 514.2: after cleanup, repeat at a main phase with the same timing and mana.
    advance_to_main(&mut unused, grant_turn + 4, P0);
    assert!(unused.state().players[1].graveyard.contains(&card));
    assert!(p1_swamps
        .iter()
        .all(|id| !unused.state().objects[id].tapped));
    let action = cast_action(&unused, card);
    assert!(
        apply(unused.state_mut(), P1, action).is_err(),
        "the unused graveyard permission expired at the previous shared turn's cleanup"
    );
}

#[test]
fn a_stolen_hildibrand_gives_neither_player_a_graveyard_adventure() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let support = printed_support_cards();
    let act_of_treason = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, support);
    let p0_feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    let p1_feeder = scenario.add_real_card(P1, "Carrion Feeder", Zone::Battlefield, support);
    let p0_hildibrand = scenario.add_real_card(P0, "Hildibrand Manderville", Zone::Hand, cards());
    let p1_hildibrand =
        scenario.add_real_card(P1, "Hildibrand Manderville", Zone::Battlefield, cards());
    for player in [P0, P1] {
        for color in [ManaColor::Black, ManaColor::Black, ManaColor::Black] {
            scenario.add_basic_land(player, color);
        }
    }
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let mut stolen = scenario.build();
    let mut p0_control = GameRunner::from_state(stolen.state().clone());
    let mut p1_control = GameRunner::from_state(stolen.state().clone());

    // CR 109.5 + CR 603.3a + CR 400.3: P0 controls the death trigger;
    // the card in P1's graveyard fits neither player's permission.
    stolen
        .cast(act_of_treason)
        .target_object(p1_hildibrand)
        .resolve();
    assert_eq!(stolen.state().objects[&p1_hildibrand].controller, P0);
    let trigger = sacrifice(&mut stolen, p0_feeder, p1_hildibrand);
    assert_eq!(stolen.state().stack.last().unwrap().controller, P0);
    assert!(stolen.state().players[1].graveyard.contains(&p1_hildibrand));
    assert!(!resolve_death_trigger(&mut stolen, p1_hildibrand, trigger));
    for player in [P0, P1] {
        if player == P1 {
            stolen
                .act(GameAction::PassPriority)
                .expect("P0 passes to P1");
        }
        assert!(matches!(
            stolen.state().waiting_for,
            WaitingFor::Priority { player: priority } if priority == player
        ));
        let mut attempt = GameRunner::from_state(stolen.state().clone());
        assert!(!offers_cast(&stolen, p1_hildibrand));
        assert!(attempt.act(cast_action(&attempt, p1_hildibrand)).is_err());
    }

    p0_control
        .cast(p0_hildibrand)
        .adventure_face(true)
        .resolve();
    assert_eq!(
        p0_control.state().objects[&p0_hildibrand].zone,
        Zone::Battlefield
    );
    assert!(!sacrifice_and_resolve(
        &mut p0_control,
        p0_feeder,
        p0_hildibrand
    ));
    assert!(matches!(
        p0_control.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(offers_cast(&p0_control, p0_hildibrand));

    p1_control
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    let trigger = sacrifice(&mut p1_control, p1_feeder, p1_hildibrand);
    assert_eq!(p1_control.state().stack.last().unwrap().controller, P1);
    assert!(!resolve_death_trigger(
        &mut p1_control,
        p1_hildibrand,
        trigger
    ));
    p1_control
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1 again");
    assert!(matches!(
        p1_control.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    assert!(offers_cast(&p1_control, p1_hildibrand));
}

fn mosswood_with_permanent_permissions(
    forest_and_muldrotha: bool,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Swamp"; 4]);
    let mosswood = scenario.add_real_card(P0, "Mosswood Dreadknight", Zone::Battlefield, cards());
    let support = printed_support_cards();
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    let lurrus = scenario.add_real_card(P0, "Lurrus of the Dream-Den", Zone::Battlefield, support);
    let muldrotha = forest_and_muldrotha.then(|| {
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario.add_real_card(P0, "Muldrotha, the Gravetide", Zone::Battlefield, support)
    });
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let mut runner = scenario.build();
    assert!(!sacrifice_and_resolve(&mut runner, feeder, mosswood));
    assert!(offers_cast(&runner, mosswood));
    (runner, mosswood, lurrus, muldrotha)
}

#[test]
fn choosing_mosswoods_creature_face_keeps_the_permission_election() {
    let (runner, mosswood, lurrus, muldrotha) = mosswood_with_permanent_permissions(true);
    let muldrotha = muldrotha.expect("Muldrotha is on the battlefield");
    let front_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Green],
        generic: 1,
    };
    assert_eq!(
        display_spell_cost(runner.state(), P0, mosswood),
        Some(front_cost.clone())
    );
    let mut choosing = GameRunner::from_state(runner.state().clone());
    choosing
        .act(cast_action(&choosing, mosswood))
        .expect("offer an Adventure face choice");
    let actions = legal_actions(choosing.state());
    assert_eq!(actions.len(), 2);
    for creature in [false, true] {
        assert!(actions.contains(&GameAction::ChooseAdventureFace { creature }));
    }

    for source in [lurrus, muldrotha] {
        let mut branch = GameRunner::from_state(choosing.state().clone());
        let waiting = branch
            .act(GameAction::ChooseAdventureFace { creature: true })
            .expect("keep choosing how to cast the creature face")
            .waiting_for;
        let WaitingFor::CastingVariantChoice {
            object_id, options, ..
        } = waiting
        else {
            panic!("expected a choice of two permanent permissions, got {waiting:?}");
        };
        assert_eq!(object_id, mosswood);
        assert_eq!(options.len(), 2);
        assert!(options.iter().all(|option| option.mana_cost == front_cost));
        let index = options
            .iter()
            .position(|option| {
                option
                    .authority
                    .as_ref()
                    .is_some_and(|authority| authority.announcement.permission.source == source)
            })
            .expect("the named permission is selectable");
        let cast = branch
            .act(GameAction::ChooseCastingVariant { index })
            .expect("cast with the chosen permission");
        assert!(cast.events.iter().any(|event| matches!(
            event, GameEvent::SpellCast { object_id, .. } if *object_id == mosswood
        )));
        let state = branch.state();
        assert_eq!(state.objects[&mosswood].name, "Mosswood Dreadknight");
        assert_eq!(state.objects[&mosswood].zone, Zone::Stack);
        let spell = state.stack.last().expect("paid creature on the stack");
        assert_eq!(spell.id, mosswood);
        assert!(matches!(
            spell.kind,
            StackEntryKind::Spell {
                actual_mana_spent: 2,
                ..
            }
        ));
        assert_eq!(
            state.graveyard_cast_permissions_used.contains(&lurrus),
            source == lurrus
        );
        assert_eq!(
            state
                .graveyard_cast_permissions_used_per_type
                .contains(&(muldrotha, CoreType::Creature)),
            source == muldrotha
        );
    }

    choosing
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("cast Dread Whispers without using either permanent permission");
    let state = choosing.state();
    let spell = state.stack.last().expect("paid Adventure on the stack");
    assert_eq!(spell.id, mosswood);
    assert_eq!(state.objects[&mosswood].name, "Dread Whispers");
    assert!(matches!(
        spell.kind,
        StackEntryKind::Spell {
            casting_variant: CastingVariant::Adventure,
            actual_mana_spent: 2,
            ..
        }
    ));
    assert!(!state.graveyard_cast_permissions_used.contains(&lurrus));
    assert!(!state
        .graveyard_cast_permissions_used_per_type
        .contains(&(muldrotha, CoreType::Creature)));
}

/// CR 716.2a + CR 601.2f: Beluna reduces the selected permanent spell
/// because it still has an Adventure while using its own characteristics.
#[test]
fn mosswoods_discounted_creature_face_keeps_its_adventure_characteristics() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Swamp"; 4]);
    let mosswood = scenario.add_real_card(P0, "Mosswood Dreadknight", Zone::Battlefield, cards());
    scenario.add_real_card(P0, "Beluna Grandsquall", Zone::Battlefield, cards());
    let support = printed_support_cards();
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    let lurrus = scenario.add_real_card(P0, "Lurrus of the Dream-Den", Zone::Battlefield, support);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();

    assert!(!sacrifice_and_resolve(&mut runner, feeder, mosswood));
    assert!(offers_cast(&runner, mosswood));
    assert_eq!(
        display_spell_cost(runner.state(), P0, mosswood),
        Some(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
    );

    let waiting = runner
        .act(cast_action(&runner, mosswood))
        .expect("offer the discounted Mosswood creature cast")
        .waiting_for;
    assert!(matches!(
        waiting,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::Adventure { object_id, .. },
        } if object_id == mosswood
    ));
    assert_eq!(
        legal_actions(runner.state()),
        vec![GameAction::ChooseAdventureFace { creature: true }]
    );
    let cast = runner
        .act(GameAction::ChooseAdventureFace { creature: true })
        .expect("cast the creature through Lurrus using the single Forest");
    assert!(cast.events.iter().any(|event| matches!(
        event, GameEvent::SpellCast { object_id, .. } if *object_id == mosswood
    )));
    let state = runner.state();
    let spell = state.stack.last().expect("paid creature on stack");
    assert_eq!(spell.id, mosswood);
    assert_eq!(state.objects[&mosswood].name, "Mosswood Dreadknight");
    assert!(matches!(
        spell.kind,
        StackEntryKind::Spell {
            actual_mana_spent: 1,
            ..
        }
    ));
    assert!(state.objects[&forest].tapped);
    assert!(state.graveyard_cast_permissions_used.contains(&lurrus));
}

#[test]
fn mosswoods_display_uses_the_payable_adventure_face() {
    let (mut runner, mosswood, lurrus, _) = mosswood_with_permanent_permissions(false);
    let adventure_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 1,
    };
    assert_eq!(
        display_spell_cost(runner.state(), P0, mosswood),
        Some(adventure_cost.clone())
    );
    let mut no_mana = GameRunner::from_state(runner.state().clone());
    for (_, object) in no_mana.state_mut().objects.iter_mut() {
        if object.zone == Zone::Battlefield
            && object.card_types.core_types.contains(&CoreType::Land)
        {
            object.tapped = true;
        }
    }
    assert_eq!(no_mana.state().players[0].mana_pool.total(), 0);
    assert_eq!(
        display_spell_cost(no_mana.state(), P0, mosswood),
        Some(adventure_cost)
    );
    assert!(!offers_cast(&no_mana, mosswood));
    runner
        .act(cast_action(&runner, mosswood))
        .expect("choose the affordable face");
    let adventure = GameAction::ChooseAdventureFace { creature: false };
    assert_eq!(legal_actions(runner.state()), vec![adventure.clone()]);
    let mut forged = GameRunner::from_state(runner.state().clone());
    assert!(forged
        .act(GameAction::ChooseAdventureFace { creature: true })
        .is_err());
    runner
        .act(adventure)
        .expect("pay for Dread Whispers with two Swamps");
    let spell = &runner.state().objects[&mosswood];
    assert_eq!(spell.name, "Dread Whispers");
    assert_eq!(spell.color, [ManaColor::Black]);
    assert!(matches!(
        runner
            .state()
            .stack
            .last()
            .expect("Adventure on the stack")
            .kind,
        StackEntryKind::Spell {
            casting_variant: CastingVariant::Adventure,
            actual_mana_spent: 2,
            ..
        }
    ));
    assert!(!runner
        .state()
        .graveyard_cast_permissions_used
        .contains(&lurrus));
}

#[test]
fn choosing_mosswoods_adventure_asks_before_using_sacrifice_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Swamp"; 4]);
    let mosswood = scenario.add_real_card(P0, "Mosswood Dreadknight", Zone::Battlefield, cards());
    let support = printed_support_cards();
    let feeder = scenario.add_real_card(P0, "Carrion Feeder", Zone::Battlefield, support);
    scenario.add_real_card(P0, "Lurrus of the Dream-Den", Zone::Battlefield, support);
    let pet = scenario.add_real_card(P0, "Blood Pet", Zone::Battlefield, support);
    scenario.add_real_card(P0, "Wastes", Zone::Battlefield, support);
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let mut without_pet = GameRunner::from_state(runner.state().clone());
    pay_feeder_sacrifice(&mut without_pet, feeder, pet);
    pass_priority_round(&mut without_pet);
    assert!(!sacrifice_and_resolve(&mut without_pet, feeder, mosswood));
    without_pet
        .act(cast_action(&without_pet, mosswood))
        .expect("offer the creature cast without a black mana source");
    assert_eq!(
        legal_actions(without_pet.state()),
        vec![GameAction::ChooseAdventureFace { creature: true }]
    );

    assert!(!sacrifice_and_resolve(&mut runner, feeder, mosswood));
    assert!(
        offers_cast(&runner, mosswood),
        "the creature route is auto-payable"
    );
    runner
        .act(cast_action(&runner, mosswood))
        .expect("the card can be cast");
    assert!(
        legal_actions(runner.state()).contains(&GameAction::ChooseAdventureFace { creature: true })
    );
    let prompt = runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choose Dread Whispers and reach its payment")
        .waiting_for;
    let WaitingFor::ManaSourceSelection { options, .. } = prompt else {
        panic!("expected a choice before sacrificing Blood Pet, got {prompt:?}");
    };
    assert_eq!(runner.state().objects[&pet].zone, Zone::Battlefield);
    let selection = options
        .into_iter()
        .find(|row| row.source.object_id == pet)
        .expect("Blood Pet can supply black mana");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .expect("explicitly use the offered Blood Pet mana ability");
    assert_eq!(runner.state().objects[&pet].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    runner
        .act(GameAction::PassPriority)
        .expect("pay for Dread Whispers");
    let spell = runner
        .state()
        .stack
        .last()
        .expect("paid Adventure on the stack");
    assert_eq!(spell.id, mosswood);
    assert!(matches!(
        spell.kind,
        StackEntryKind::Spell {
            casting_variant: CastingVariant::Adventure,
            actual_mana_spent: 2,
            ..
        }
    ));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn saved_impulse_grant_without_provenance_still_casts_from_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let support = printed_support_cards();
    let impulse = scenario.add_real_card(P0, "Reckless Impulse", Zone::Hand, support);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, support);
    scenario.add_real_card(P0, "Mountain", Zone::Library, support);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();
    runner.cast(impulse).resolve();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Exile);
    let [permission] = runner.state().objects[&bolt].casting_permissions.as_slice() else {
        panic!("Reckless Impulse grants one live permission");
    };
    assert!(matches!(
        permission,
        CastingPermission::PlayFromExile {
            provenance: PlayFromExileProvenance::Impulse,
            ..
        }
    ));
    let old_wire_form =
        serde_json::to_value(permission).expect("serialize the implicit provenance");
    assert!(old_wire_form.get("provenance").is_none());

    let mut restored = restore_saved_game(&runner);
    assert!(offers_cast(&restored, bolt));
    let paid = restored.cast(bolt).target_player(P1).commit();
    assert!(paid.events().iter().any(|event| matches!(
        event,
        GameEvent::SpellCast { object_id, cast_mana_spent: Some(1), .. } if *object_id == bolt
    )));
    paid.resolve();
    assert_eq!(restored.state().objects[&bolt].zone, Zone::Graveyard);
    assert!(matches!(
        restored.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(restored.state().players[1].life, 17);
}

#[test]
fn second_seat_can_cast_divination_from_hand_on_its_shared_turn() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Island"; 2]);
    let card = scenario.add_real_card(P1, "Divination", Zone::Hand, printed_support_cards());
    let islands: [_; 3] = std::array::from_fn(|_| scenario.add_basic_land(P1, ManaColor::Blue));
    let mut runner = scenario.build();

    // CR 117.1a + CR 805.4a + CR 805.5a: P0 represents the team, so
    // the same empty main phase and team priority also let P1 cast a sorcery.
    assert_eq!(runner.state().active_player, P0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(runner.state().stack.is_empty());
    let offered = validated_candidate_actions_for_semantic_owner(runner.state(), P1)
        .iter()
        .any(|candidate| {
            matches!(candidate.action, GameAction::CastSpell { object_id, .. } if object_id == card)
        });
    let action = cast_action(&runner, card);
    let outcome = apply(runner.state_mut(), P1, action)
        .expect("P1 can cast Divination from hand in their team's main phase");
    assert!(offered, "P1 is also offered the hand cast");
    assert!(outcome.events.iter().any(|event| matches!(
        event,
        GameEvent::SpellCast { object_id, cast_mana_spent: Some(3), .. } if *object_id == card
    )));
    let spell = runner
        .state()
        .stack
        .last()
        .expect("Divination on the stack");
    assert_eq!(spell.id, card);
    assert_eq!(spell.controller, P1);
    assert!(islands.iter().all(|id| runner.state().objects[id].tapped));

    runner.pass_holding_team().expect("first team passes");
    let events = runner.pass_holding_team().expect("resolve Divination");
    let draws = events
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P1, .. }))
        .count();
    assert_eq!(draws, 2);
    assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
}
