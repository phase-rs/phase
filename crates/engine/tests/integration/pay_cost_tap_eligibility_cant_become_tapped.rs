//! A permanent that can't become tapped is not a resource for a resolution-time
//! tap cost, so it is never offered to pay one.
//!
//! Redcap Raiders: "Whenever this creature attacks, you may tap an untapped
//! non-Human creature you control. If you do, this creature gets +1/+1 and gains
//! trample until end of turn."
//!
//! Ood Sphere (Red-Eye): "Whenever chaos ensues, for each opponent, goad up to
//! one target creature that opponent controls. Until your next turn, those
//! creatures can't become tapped unless they're being declared as attackers."
//! Ruling (2023-10-13): "The creatures goaded by the Red-Eye ability can't be
//! tapped by effects or tapped to pay any costs of abilities."
//!
//! Wall of Wood: "Defender (This creature can't attack.)"
//!
//! CR 101.2: the "can't" effect takes precedence over the cost's permission.
//! CR 118.3: a player can't pay a cost without the resources to pay it fully, and
//! CR 701.26a: only untapped permanents can be tapped, so a creature that can't
//! become tapped is no resource for the tap. CR 118.12: Redcap Raiders' "you may
//! tap … If you do" is a cost paid on resolution; CR 608.2d: the player can't
//! choose an impossible option, so with no eligible creature the option isn't
//! offered and "If you do" is false.
//!
//! The restricted creature is a defender: Red-Eye goads it, and a goaded creature
//! attacks each combat if able (CR 701.15b), which would tap it by attacking
//! (CR 508.1f) and leave nothing to test. A creature with defender can't attack
//! (CR 702.3b), so it stays untapped while Redcap Raiders attacks alone.
//!
//! Dropping the `object_cant_tap` conjunct from `casting.rs`'s
//! `tap_state_change_cost_eligible` turns the Raiders tests red: the lone-defender test stops
//! at `OptionalEffectChoice` (an offered tap nobody can complete), and the
//! two-creature test offers the restricted wall beside Grizzly Bears.

use engine::ai_support::legal_actions;
use engine::database::synthesis::synthesize_planechase;
use engine::game::combat::AttackTarget;
use engine::game::functioning_abilities::active_static_definitions;
use engine::game::keywords::has_keyword;
use engine::game::object_reads::Reader;
use engine::game::planechase::{active_plane, chaos_ensues};
use engine::game::printed_cards::apply_card_face_to_object;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::process_triggers;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{TapCreaturesSelectionMode, TargetRef};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, CostResume, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const REDCAP_RAIDERS: &str = "Whenever this creature attacks, you may tap an untapped non-Human creature you control. If you do, this creature gets +1/+1 and gains trample until end of turn.";

struct Board {
    runner: GameRunner,
    plane: ObjectId,
    raiders: ObjectId,
    wall: ObjectId,
    bystanders: Vec<ObjectId>,
    spirits: ObjectId,
}

/// Two-player Planechase with Ood Sphere as P0's active plane, P0's precombat
/// main phase. P1 controls Redcap Raiders, Wall of Wood and `bystanders`.
fn board(bystanders: &[&str]) -> Board {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Island"; 3]);
    let plane = scenario.add_real_card(P0, "Ood Sphere", Zone::Command, db);
    let mut face = db
        .get_face_by_name("Ood Sphere")
        .expect("plane face")
        .clone();
    let types: Vec<_> = face
        .card_type
        .core_types
        .iter()
        .map(ToString::to_string)
        .collect();
    face.triggers = parse_oracle_text(
        face.oracle_text.as_deref().expect("Ood Sphere Oracle text"),
        &face.name,
        &[],
        &types,
        &face.card_type.subtypes,
    )
    .triggers;
    // The card export runs this after parsing so plane triggers function from command.
    synthesize_planechase(&mut face);
    let raiders = scenario
        .add_creature_from_oracle(P1, "Redcap Raiders", 3, 2, REDCAP_RAIDERS)
        .with_subtypes(vec!["Goblin", "Warrior"])
        .id();
    let wall = scenario.add_real_card(P1, "Wall of Wood", Zone::Battlefield, db);
    let bystanders = bystanders
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db))
        .collect();
    let spirits = scenario.add_real_card(P1, "Triplicate Spirits", Zone::Library, db);
    let mut runner = scenario.build();
    apply_card_face_to_object(runner.state_mut().objects.get_mut(&plane).unwrap(), &face);
    runner.state_mut().planar_controller = Some(P0);
    assert_eq!(active_plane(runner.state()), Some(plane));
    Board {
        runner,
        plane,
        raiders,
        wall,
        bystanders,
        spirits,
    }
}

/// CR 311.7: chaos ensues on P0's turn, so Ood Sphere's chaos ability (Red-Eye)
/// triggers; P0 goads the wall with it.
fn apply_red_eye(runner: &mut GameRunner, plane: ObjectId, wall: ObjectId) {
    let mut events = Vec::new();
    chaos_ensues(runner.state_mut(), &mut events);
    process_triggers(runner.state_mut(), &events);
    for _ in 0..20 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority toward Red-Eye's target prompt");
    }
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection {
                player: P0,
                source_id: Some(source),
                selection,
                ..
            } if *source == plane && selection.current_legal_targets.contains(&TargetRef::Object(wall))
        ),
        "expected Red-Eye's target prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(wall)),
        })
        .unwrap();
    assert_eq!(runner.state().stack.back().unwrap().source_id, plane);
    runner.resolve_top();
    assert_priority(runner, P0);
    assert!(runner.state().objects[&wall].goaded_by.contains(&P0));
}

/// Moves to P1's turn and declares Redcap Raiders alone as an attacker, leaving
/// its attack trigger as the only stack entry.
fn attack_with_raiders(runner: &mut GameRunner, raiders: ObjectId) {
    advance_to_player_main(runner, P1);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(raiders, AttackTarget::Player(P0))])
        .unwrap();
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1);
    assert_eq!(stack.back().unwrap().source_id, raiders);
}

/// The Red-Eye restriction is live on P1's turn when the Raiders trigger
/// resolves (it lasts until P0's next turn).
fn assert_red_eye_live(runner: &GameRunner, wall: ObjectId) {
    let state = runner.state();
    let wall_obj = &state.objects[&wall];
    assert!(!wall_obj.tapped);
    assert_eq!(wall_obj.controller, P1);
    assert!(wall_obj.goaded_by.contains(&P0));
    assert!(
        active_static_definitions(state, wall_obj).any(|sd| matches!(sd.mode, StaticMode::CantTap))
    );
}

/// CR 118.12: the Raiders' optional tap opened for P1.
fn assert_tap_offered(runner: &GameRunner, raiders: ObjectId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == raiders
        ),
        "expected the Raiders' optional tap, got {:?}",
        runner.state().waiting_for
    );
}

/// The Raiders' resolution tap-cost prompt offering exactly `expected`.
fn assert_tap_prompt(runner: &GameRunner, expected: &[ObjectId]) {
    let WaitingFor::PayCost {
        player,
        kind,
        choices,
        count,
        min_count,
        resume,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Raiders' tap-cost prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(
        *kind,
        PayCostKind::TapCreatures {
            mode: TapCreaturesSelectionMode::Fixed,
            direction: engine::types::ability::TapStateChange::Tap,
        }
    );
    assert_eq!((*count, *min_count), (1, 1));
    assert_eq!(*resume, CostResume::Resolution);
    assert_eq!(
        choices.as_slice(),
        expected,
        "CR 101.2: only creatures that can become tapped are offered"
    );
}

/// "If you do": Redcap Raiders got +1/+1 and trample.
fn assert_raiders_pumped(runner: &GameRunner, raiders: ObjectId) {
    let obj = &runner.state().objects[&raiders];
    assert_eq!(obj.power(Reader::Outside), Some(4));
    assert_eq!(obj.toughness(Reader::Outside), Some(3));
    assert!(has_keyword(obj, &Keyword::Trample));
}

fn advance_to_player_main(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..64 {
        if runner.state().active_player == player && runner.state().phase == Phase::PreCombatMain {
            assert_priority(runner, player);
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority).unwrap(),
            WaitingFor::DeclareAttackers { .. } => runner.declare_attackers(&[]).unwrap(),
            ref other => panic!("unexpected prompt while advancing to main phase: {other:?}"),
        };
    }
    panic!("did not reach main phase for {player:?}");
}

fn assert_priority(runner: &GameRunner, player: PlayerId) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: actual } if actual == player),
        "expected priority for {player:?} during {:?}, got {:?}",
        runner.state().phase,
        runner.state().waiting_for,
    );
}

/// CR 118.3 + CR 701.26a + CR 101.2 + CR 608.2d: the only untapped non-Human
/// creature P1 controls can't become tapped (Raiders tapped by attacking,
/// CR 508.1f), so the optional tap is impossible and never offered, and "If you
/// do" is false (CR 118.12).
#[test]
fn redcap_raiders_offers_no_tap_when_only_a_red_eye_defender_is_eligible() {
    let Board {
        mut runner,
        plane,
        raiders,
        wall,
        ..
    } = board(&[]);
    apply_red_eye(&mut runner, plane, wall);
    attack_with_raiders(&mut runner, raiders);

    // Reach: the trigger is about to resolve with the restricted wall as the
    // only otherwise-eligible creature.
    assert_red_eye_live(&runner, wall);
    assert!(runner.state().objects[&raiders].tapped);
    let attackers: Vec<_> = runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .map(|attacker| attacker.object_id)
        .collect();
    assert_eq!(attackers, vec![raiders]);

    runner.resolve_top();

    assert_priority(&runner, P1);
    assert!(!runner.state().objects[&wall].tapped);
    let raiders_obj = &runner.state().objects[&raiders];
    assert_eq!(raiders_obj.power(Reader::Outside), Some(3));
    assert_eq!(raiders_obj.toughness(Reader::Outside), Some(2));
    assert!(!has_keyword(raiders_obj, &Keyword::Trample));
}

/// Paired reach guard: the same wall without Red-Eye is offered and pays, so the
/// previous test's missing prompt is the restriction alone.
#[test]
fn redcap_raiders_taps_the_same_defender_without_red_eye() {
    let Board {
        mut runner,
        raiders,
        wall,
        ..
    } = board(&[]);
    attack_with_raiders(&mut runner, raiders);
    runner.resolve_top();

    assert_tap_offered(&runner, raiders);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_tap_prompt(&runner, &[wall]);
    runner
        .act(GameAction::SelectCards { cards: vec![wall] })
        .unwrap();

    assert!(runner.state().objects[&wall].tapped);
    assert_raiders_pumped(&runner, raiders);
    assert_priority(&runner, P1);
}

/// CR 101.2: beside an unrestricted creature, only that creature is offered; the
/// restriction's controller (P0, through Ood Sphere) differs from the payer (P1).
#[test]
fn redcap_raiders_offers_only_the_unrestricted_creature_beside_a_red_eye_defender() {
    let Board {
        mut runner,
        plane,
        raiders,
        wall,
        bystanders,
        ..
    } = board(&["Grizzly Bears"]);
    let bears = bystanders[0];
    apply_red_eye(&mut runner, plane, wall);
    attack_with_raiders(&mut runner, raiders);
    assert_red_eye_live(&runner, wall);
    runner.resolve_top();

    assert_tap_offered(&runner, raiders);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_tap_prompt(&runner, &[bears]);

    // Hostile: submitting the restricted wall is refused and taps nothing.
    let mut prohibited = GameRunner::from_state(runner.state().clone());
    assert!(prohibited
        .act(GameAction::SelectCards { cards: vec![wall] })
        .is_err());
    assert!(!prohibited.state().objects[&wall].tapped);

    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .unwrap();
    assert!(runner.state().objects[&bears].tapped);
    assert!(!runner.state().objects[&wall].tapped);
    assert_raiders_pumped(&runner, raiders);
    assert_priority(&runner, P1);
}

/// CR 614.17b + CR 702.51a: the restricted wall can't be tapped for convoke, so
/// it doesn't make Triplicate Spirits payable through Bolas's Citadel. Two
/// Pristine Talismans supply the missing life and two of the three taxes.
#[test]
fn convoke_offer_does_not_count_a_red_eye_defender() {
    for restricted in [true, false] {
        let Board {
            mut runner,
            plane,
            raiders,
            wall,
            bystanders,
            spirits,
        } = board(&[
            "Pristine Talisman",
            "Pristine Talisman",
            "Bolas's Citadel",
            "Sphere of Resistance",
            "Sphere of Resistance",
            "Sphere of Resistance",
        ]);
        if restricted {
            apply_red_eye(&mut runner, plane, wall);
        }
        advance_to_player_main(&mut runner, P1);
        let state = runner.state_mut();
        state.objects.get_mut(&raiders).unwrap().tapped = true;
        state.players[1].life = 5;
        state.players[1].library.retain(|id| *id != spirits);
        state.players[1].library.insert(0, spirits);
        let cast = GameAction::CastSpell {
            object_id: spirits,
            card_id: state.objects[&spirits].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        };
        assert_eq!(legal_actions(runner.state()).contains(&cast), !restricted);
        if restricted {
            assert_red_eye_live(&runner, wall);
            assert!(runner.act(cast).is_err());
            continue;
        }
        runner.act(cast).unwrap();
        for &source_id in &bystanders[..2] {
            runner
                .act(GameAction::ActivateAbility {
                    source_id,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .unwrap();
        }
        let convoke = legal_actions(runner.state())
            .into_iter()
            .find(
                |a| matches!(a, GameAction::TapForConvoke { object_id, .. } if *object_id == wall),
            )
            .unwrap();
        runner.act(convoke).unwrap();
        runner.act(GameAction::PassPriority).unwrap();
        assert_eq!(runner.state().stack.back().unwrap().id, spirits);
        assert_eq!(runner.life(P1), 1);
    }
}
