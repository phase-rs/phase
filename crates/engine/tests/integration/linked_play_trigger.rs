use std::path::Path;
use std::sync::OnceLock;

use crate::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::game_object::{ExileSupplier, LinkedAbilitySource};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CastingPermission, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const PROWL: &str = "Prowl, Stoic Strategist";
const VISIONARY: &str = "Voltaic Visionary";

fn oracle_fixture() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json");
        CardDatabase::from_mtgjson(&path).expect("load printed linked-play cards")
    })
}

fn priority(runner: &GameRunner, player: PlayerId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
    );
}

fn tap_land(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, actions) = engine::ai_support::legal_actions_full(runner.state());
    let action = actions[&land]
        .iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("basic land can produce mana");
    runner.act(action.clone()).expect("tap land for mana");
}

fn cast(runner: &mut GameRunner, card: ObjectId, targets: Vec<TargetRef>) {
    let card_id = runner.state().objects[&card].card_id;
    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce spell")
        .events;
    // A lone legal target is chosen automatically.
    if !targets.is_empty()
        && matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        )
    {
        events.extend(
            runner
                .act(GameAction::SelectTargets { targets })
                .expect("choose spell targets")
                .events,
        );
    }
    assert_eq!(runner.state().objects[&card].zone, Zone::Stack);
    assert!(events.iter().any(|event| matches!(event,
        GameEvent::SpellCast { object_id, .. } if *object_id == card
    )));
}

fn play_land(runner: &mut GameRunner, land: ObjectId) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&land].card_id;
    let result = runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("play land");
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
    result.events
}

fn linked_supplier(runner: &GameRunner, source: ObjectId, card: ObjectId) -> LinkedAbilitySource {
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
    let link = runner
        .state()
        .exile_links
        .iter()
        .find(|link| link.source_id == source && link.exiled_id == card)
        .expect("the printed exile ability tracks its card");
    let Some(ExileSupplier::Paired(supplier)) = link.supplier else {
        panic!("expected paired supplier, got {link:?}");
    };
    assert_eq!(supplier.creator.object_id, source);
    assert_eq!(
        supplier.creator.incarnation,
        runner.state().objects[&source].incarnation
    );
    supplier
}

fn payoffs(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .count()
}

fn attack_and_exile(runner: &mut GameRunner, prowl: ObjectId, card: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(prowl, AttackTarget::Player(P1))])
        .expect("attack with Prowl");
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Prowl's attack target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(card)));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(card)],
        })
        .expect("exile the tapped creature");
    runner.advance_until_stack_empty();
    linked_supplier(runner, prowl, card);
    assert!(runner.state().objects[&card]
        .casting_permissions
        .iter()
        .any(|permission| matches!(
            permission, CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P1
        )));
}

struct ProwlBoard {
    runner: GameRunner,
    prowl: ObjectId,
    sailors: [ObjectId; 2],
    islands: [ObjectId; 2],
    plains: ObjectId,
    cloudshift: ObjectId,
    mountains: [ObjectId; 4],
    assault: ObjectId,
}

fn prowl_board() -> ProwlBoard {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let prowl = scenario.add_real_card(P0, PROWL, Zone::Battlefield, oracle_fixture());
    let sailors = std::array::from_fn(|_| {
        scenario.add_real_card(P1, "Spectral Sailor", Zone::Battlefield, db)
    });
    let islands =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Island", Zone::Battlefield, db));
    let mountains =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db));
    let plains = scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    let assault = scenario.add_real_card(P0, "Relentless Assault", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Plains", Zone::Library, db);
    }
    let mut runner = scenario.build();
    for sailor in sailors {
        runner.state_mut().objects.get_mut(&sailor).unwrap().tapped = true;
    }
    attack_and_exile(&mut runner, prowl, sailors[0]);
    ProwlBoard {
        runner,
        prowl,
        sailors,
        islands,
        plains,
        cloudshift,
        mountains,
        assault,
    }
}

fn exile_second_sailor(board: &mut ProwlBoard) {
    let runner = &mut board.runner;
    for _ in 0..24 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("leave Prowl unblocked");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("finish combat");
            }
            ref other => panic!("unexpected combat prompt: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    priority(runner, P0);
    for mountain in board.mountains {
        tap_land(runner, mountain);
    }
    cast(runner, board.assault, vec![]);
    runner.advance_until_stack_empty();
    attack_and_exile(runner, board.prowl, board.sailors[1]);
}

fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
    {
        runner
            .act(GameAction::PassPriority)
            .expect("pass to the other player");
    }
    priority(runner, player);
}

fn cast_first_sailor(board: &mut ProwlBoard) {
    pass_to(&mut board.runner, P1);
    tap_land(&mut board.runner, board.islands[0]);
    cast(&mut board.runner, board.sailors[0], vec![]);
}

#[test]
fn prowl_draws_for_the_owner_playing_its_card() {
    let mut board = prowl_board();
    let before = board.runner.state().players[0].hand.len();
    cast_first_sailor(&mut board);
    assert_eq!(payoffs(&board.runner, board.prowl), 1);
    board.runner.resolve_top();
    assert_eq!(
        board.runner.state().objects[&board.sailors[0]].zone,
        Zone::Stack
    );
    assert_eq!(board.runner.state().players[0].hand.len(), before + 1);
    assert!(board.runner.state().objects[&board.prowl].transformed);
}

#[test]
fn prowl_observes_a_linked_cast_authorized_by_another_source() {
    let mut board = prowl_board();
    let sailor = board
        .runner
        .state_mut()
        .objects
        .get_mut(&board.sailors[0])
        .unwrap();
    assert_eq!(sailor.casting_permissions.len(), 1);
    let CastingPermission::PlayFromExile { source_id, .. } = &mut sailor.casting_permissions[0]
    else {
        panic!("Prowl grants a play permission");
    };
    assert_eq!(*source_id, Some(board.prowl));
    // Model an independently granted permission as the only authorization.
    // The printed attack supplied the linked exile, which remains intact.
    *source_id = Some(board.islands[0]);
    cast_first_sailor(&mut board);
    assert_eq!(payoffs(&board.runner, board.prowl), 1);
    board.runner.resolve_top();
    assert!(board.runner.state().objects[&board.prowl].transformed);
}

#[test]
fn prowl_back_face_does_not_observe_its_remaining_exiled_card() {
    let mut board = prowl_board();
    exile_second_sailor(&mut board);
    cast_first_sailor(&mut board);
    assert_eq!(payoffs(&board.runner, board.prowl), 1);
    board.runner.advance_until_stack_empty();
    assert!(board.runner.state().objects[&board.prowl].transformed);
    linked_supplier(&board.runner, board.prowl, board.sailors[1]);
    pass_to(&mut board.runner, P1);
    tap_land(&mut board.runner, board.islands[1]);
    cast(&mut board.runner, board.sailors[1], vec![]);
    assert_eq!(payoffs(&board.runner, board.prowl), 0);
    assert!(board.runner.state().objects[&board.prowl].transformed);
}

#[test]
fn prowl_resolves_two_pending_draws_and_only_one_conversion() {
    let mut board = prowl_board();
    exile_second_sailor(&mut board);
    let before = board.runner.state().players[0].hand.len();
    cast_first_sailor(&mut board);
    assert_eq!(payoffs(&board.runner, board.prowl), 1);
    pass_to(&mut board.runner, P1);
    tap_land(&mut board.runner, board.islands[1]);
    cast(&mut board.runner, board.sailors[1], vec![]);
    assert_eq!(payoffs(&board.runner, board.prowl), 2);
    board.runner.resolve_top();
    assert_eq!(board.runner.state().players[0].hand.len(), before + 1);
    assert!(board.runner.state().objects[&board.prowl].transformed);
    board.runner.advance_until_stack_empty();
    assert_eq!(board.runner.state().players[0].hand.len(), before + 2);
    assert!(board.runner.state().objects[&board.prowl].transformed);
    assert!(board.runner.state().stack.is_empty());
}

fn blink_prowl(board: &mut ProwlBoard) {
    let before = board.runner.state().objects[&board.prowl].incarnation;
    pass_to(&mut board.runner, P0);
    tap_land(&mut board.runner, board.plains);
    cast(
        &mut board.runner,
        board.cloudshift,
        vec![TargetRef::Object(board.prowl)],
    );
    board.runner.resolve_top();
    let prowl = &board.runner.state().objects[&board.prowl];
    assert_eq!(prowl.zone, Zone::Battlefield);
    assert_ne!(prowl.incarnation, before);
    assert!(!prowl.transformed);
}

#[test]
fn blinking_prowl_before_the_play_does_not_rebind_its_link() {
    let mut board = prowl_board();
    blink_prowl(&mut board);
    cast_first_sailor(&mut board);
    assert_eq!(payoffs(&board.runner, board.prowl), 0);
    assert!(!board.runner.state().objects[&board.prowl].transformed);
}

#[test]
fn blinking_prowl_after_the_play_preserves_the_draw_only() {
    let mut board = prowl_board();
    cast_first_sailor(&mut board);
    assert_eq!(payoffs(&board.runner, board.prowl), 1);
    blink_prowl(&mut board);
    let before = board.runner.state().players[0].hand.len();
    board.runner.resolve_top();
    assert_eq!(board.runner.state().players[0].hand.len(), before + 1);
    assert!(!board.runner.state().objects[&board.prowl].transformed);
    assert_eq!(
        board.runner.state().objects[&board.sailors[0]].zone,
        Zone::Stack
    );
}

fn visionary_exile(
    runner: &mut GameRunner,
    source: ObjectId,
    card: ObjectId,
) -> LinkedAbilitySource {
    runner.activate(source, 0).resolve();
    assert!(runner.state().stack.is_empty());
    priority(runner, P0);
    linked_supplier(runner, source, card)
}

#[test]
fn visionary_observes_the_linked_land_but_another_visionary_does_not() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, VISIONARY, Zone::Battlefield, oracle_fixture());
    let foreign = scenario.add_real_card(P0, VISIONARY, Zone::Battlefield, oracle_fixture());
    let land = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let mut runner = scenario.build();
    let supplier = visionary_exile(&mut runner, source, land);
    let events = play_land(&mut runner, land);
    assert!(events.iter().any(|event| matches!(event,
        GameEvent::LandPlayed { object_id, linked_exile, .. }
            if *object_id == land && linked_exile == &[supplier]
    )));
    assert_eq!(payoffs(&runner, source), 1);
    assert_eq!(payoffs(&runner, foreign), 0);
    runner.advance_until_stack_empty();
    assert!(runner.state().objects[&source].transformed);
    assert!(!runner.state().objects[&foreign].transformed);
}

#[test]
fn visionary_transforms_before_its_linked_spell_resolves() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let visionary = scenario.add_real_card(P0, VISIONARY, Zone::Battlefield, oracle_fixture());
    let spell = scenario.add_real_card(P0, "Spectral Sailor", Zone::Library, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut runner = scenario.build();
    visionary_exile(&mut runner, visionary, spell);
    tap_land(&mut runner, island);
    cast(&mut runner, spell, vec![]);
    assert_eq!(payoffs(&runner, visionary), 1);
    runner.resolve_top();
    assert!(runner.state().objects[&visionary].transformed);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
}

#[test]
fn visionary_does_not_observe_a_linked_land_put_onto_the_battlefield() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let visionary = scenario.add_real_card(P0, VISIONARY, Zone::Battlefield, oracle_fixture());
    let land = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let sower = scenario.add_real_card(P1, "Oblivion Sower", Zone::Hand, db);
    let mountains: [_; 6] =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db));
    for _ in 0..4 {
        scenario.add_real_card(P0, "Spectral Sailor", Zone::Library, db);
    }
    scenario.add_real_card(P1, "Mountain", Zone::Library, db);
    let mut runner = scenario.build();
    let supplier = visionary_exile(&mut runner, visionary, land);

    runner.advance_to_end_step();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner
            .declare_attackers(&[])
            .expect("attack with no creatures");
        runner.advance_to_end_step();
    }
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    priority(&runner, P1);
    assert_eq!(linked_supplier(&runner, visionary, land), supplier);
    for mountain in mountains {
        tap_land(&mut runner, mountain);
    }

    let outcome = runner
        .cast(sower)
        .target_player(P0)
        .commit()
        .accept_optional()
        .resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        zone,
        destination,
        source_id,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected Oblivion Sower's exile choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!((*player, *source_id), (P1, sower));
    assert_eq!(
        (*zone, *destination),
        (Zone::Exile, Some(Zone::Battlefield))
    );
    assert_eq!(cards.as_slice(), &[land]);
    assert_eq!(linked_supplier(&runner, visionary, land), supplier);

    let result = runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .expect("put the linked Forest onto the battlefield");
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&land].controller, P1);
    for event in outcome.events().iter().chain(&result.events) {
        assert!(!matches!(event, GameEvent::LandPlayed { .. }));
        assert!(
            !matches!(event, GameEvent::AbilityTriggered { source_id, .. } if *source_id == visionary)
        );
    }
    assert_eq!(payoffs(&runner, visionary), 0);
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    priority(&runner, P1);
    assert!(!runner.state().objects[&visionary].transformed);
}
