//! MSH Wave 1 — Klaw, Master of Sound: "Whenever you play a card from exile, …".
//!
//! `PlayCard` triggers now accept an optional `from <zone>` origin tail. Klaw is
//! not in the local fixture (MSH is release-gated), so this drives the real
//! parser + trigger matcher through representative Oracle text.
//!
//! "Play a card" = cast a spell OR play a land (CR 601.1a). The cast half routes
//! the origin through `spell_cast_origin` (already runtime-honored by
//! `match_spell_cast`, exercised by Rocco, Street Chef). This test pins the LAND
//! half: `match_play_card` gates `LandPlayed` events on the same
//! `spell_cast_origin` constraint (CR 305.1). One test exercises both the parser
//! (D.2 — capturing `from exile`) and the matcher gate (D.3):
//!   * Revert D.2 (origin stays `Any`) ⇒ the hand-play case fires ⇒ assertion fails.
//!   * Revert D.3 (no land-half gate)  ⇒ the hand-play case fires ⇒ assertion fails.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::casting::spell_objects_available_to_cast;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::{drain_order_triggers_with_identity, process_triggers};
use engine::game::zones::create_object;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    CardPlayMode, CastingPermission, DamageKindFilter, Duration, Effect, EffectKind,
    LibraryPosition, ManaSpendPermission, PermissionGrantee, QuantityExpr, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId, TrackedSetId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::{assert_damage_dealt, shared_card_db};

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const KLAW_ORACLE: &str = "Whenever you play a card from exile, you gain 2 life.";

fn drain_priority(runner: &mut engine::game::scenario::GameRunner) {
    let mut guard = 0;
    while !runner.state().stack.is_empty() {
        guard += 1;
        assert!(guard < 60, "stack did not drain");
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                if runner.act(GameAction::PassPriority).is_err() {
                    break;
                }
            }
            _ => break,
        }
    }
}

/// Play a land FROM EXILE ⇒ Klaw fires (gain 2 life).
#[test]
fn klaw_fires_on_land_played_from_exile() {
    let mut scenario = GameScenario::new_n_player(2, 13);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Klaw, Master of Sound", 2, 3, KLAW_ORACLE);

    let mut runner = scenario.build();
    runner.state_mut().turn_number = 2;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let land = create_object(
        runner.state_mut(),
        CardId(50_000),
        P0,
        "Some Land".to_string(),
        Zone::Battlefield,
    );

    let life_before = runner.life(P0);
    let events = vec![GameEvent::LandPlayed {
        object_id: land,
        player_id: P0,
        from_zone: Zone::Exile,
        linked_exile: Vec::new(),
    }];
    process_triggers(runner.state_mut(), &events);
    drain_priority(&mut runner);

    assert_eq!(
        runner.life(P0),
        life_before + 2,
        "playing a land from exile must fire 'whenever you play a card from exile'"
    );
}

/// Play a land FROM HAND ⇒ Klaw does NOT fire. This is the discriminating
/// negative: without the parser origin capture (D.2) or the land-half origin
/// gate (D.3), this hand play would also fire.
#[test]
fn klaw_does_not_fire_on_land_played_from_hand() {
    let mut scenario = GameScenario::new_n_player(2, 17);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Klaw, Master of Sound", 2, 3, KLAW_ORACLE);

    let mut runner = scenario.build();
    runner.state_mut().turn_number = 2;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let land = create_object(
        runner.state_mut(),
        CardId(50_001),
        P0,
        "Some Land".to_string(),
        Zone::Battlefield,
    );

    let life_before = runner.life(P0);
    let events = vec![GameEvent::LandPlayed {
        object_id: land,
        player_id: P0,
        from_zone: Zone::Hand,
        linked_exile: Vec::new(),
    }];
    process_triggers(runner.state_mut(), &events);
    drain_priority(&mut runner);

    assert_eq!(
        runner.life(P0),
        life_before,
        "playing a land from hand must NOT fire the from-exile trigger"
    );
}

/// Negative: an OPPONENT playing a land from exile must not fire Klaw
/// (`valid_target = Controller`).
#[test]
fn klaw_does_not_fire_on_opponent_land_from_exile() {
    let mut scenario = GameScenario::new_n_player(2, 19);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Klaw, Master of Sound", 2, 3, KLAW_ORACLE);

    let mut runner = scenario.build();
    runner.state_mut().turn_number = 2;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let land = create_object(
        runner.state_mut(),
        CardId(50_002),
        P1,
        "Opp Land".to_string(),
        Zone::Battlefield,
    );

    let life_before = runner.life(P0);
    let events = vec![GameEvent::LandPlayed {
        object_id: land,
        player_id: P1,
        from_zone: Zone::Exile,
        linked_exile: Vec::new(),
    }];
    process_triggers(runner.state_mut(), &events);
    drain_priority(&mut runner);

    assert_eq!(
        runner.life(P0),
        life_before,
        "an opponent playing a land from exile must not fire Klaw (controller-scoped)"
    );
}

// ===========================================================================
// Combat-damage trigger verification (T-K1..T-K2, T-K4..T-K9)
//
// The printed Klaw fixture face through the real combat pipeline:
// DeclareAttackers -> combat damage -> DamageDone trigger -> ExileTop face
// down (CR 406.3) -> lingering Play grant with the any-type rider (CR 609.4b).
// The three PlayCard half-tests above stay untouched.
// ===========================================================================

/// Verbatim Oracle text of Klaw, Master of Sound (MTGJSON `MSC` + Scryfall,
/// `\n` joins) — the full card, driving only the T-K8 shape test below. (The
/// short `KLAW_ORACLE` above drives only the PlayCard half-tests; the runtime
/// tests drive the printed fixture face.)
const KLAW_VERBATIM: &str = "Deathtouch\nWhenever you play a card from exile, Klaw gains indestructible until end of turn.\nWhenever Klaw deals combat damage to a player, look at the top card of that player's library, then exile it face down. You may play it for as long as it remains exiled. Mana of any type can be spent to cast a spell this way.";

/// Klaw on the battlefield as the printed fixture face (not inline Oracle:
/// deleting its combat trigger from the fixture breaks the tests below).
/// `add_real_card` places pre-existing permanents (`summoning_sick = false`),
/// so Klaw can attack at once.
fn add_klaw(scenario: &mut GameScenario, db: &CardDatabase) -> ObjectId {
    scenario.add_real_card(P0, "Klaw, Master of Sound", Zone::Battlefield, db)
}

/// Copied from `cast_grant_mana_rider_conjunct.rs`: the concession every
/// permission recorded on `card` carries. Exact: a permission without one
/// reads `None`, so a half-stamped card fails, and a card with no permission
/// at all yields an empty list.
fn recorded_concessions(runner: &GameRunner, card: ObjectId) -> Vec<Option<ManaSpendPermission>> {
    runner.state().objects[&card]
        .casting_permissions
        .iter()
        .map(|permission| match permission {
            CastingPermission::ExileWithAltCost {
                mana_spend_permission,
                ..
            }
            | CastingPermission::PlayFromExile {
                mana_spend_permission,
                ..
            } => *mana_spend_permission,
            other => panic!("unexpected permission recorded on the granted card: {other:?}"),
        })
        .collect()
}

/// Copied from `cast_grant_mana_rider_conjunct.rs`: two untapped Swamps for P0.
fn two_swamps(scenario: &mut GameScenario) -> [ObjectId; 2] {
    [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ]
}

/// Drive one combat from PreCombatMain priority through damage plus trigger
/// resolution, collecting every emitted event. `main.rs`'s `rules::run_combat`
/// is unavailable in this shard, so this follows the in-shard Ragavan pattern
/// (`issue_6102_ragavan_exile_cast.rs`): declare by hand, then drive. Two
/// phases, because stopping at the first empty-stack priority would return
/// before damage is dealt: first pass until the lead attacker deals damage,
/// then drain the stack (trigger resolution) like
/// `support::advance_until_stack_empty_and_collect_events`, with a
/// DeclareBlockers arm for the blocked case.
fn drive_combat_and_drain(
    runner: &mut GameRunner,
    attackers: Vec<ObjectId>,
    blockers: Vec<(ObjectId, ObjectId)>,
) -> Vec<GameEvent> {
    let mut events = Vec::new();
    runner.pass_both_players();
    let lead_attacker = attackers.first().copied().expect("at least one attacker");
    let attacks = attackers
        .into_iter()
        .map(|id| (id, AttackTarget::Player(P1)))
        .collect();
    events.extend(
        runner
            .act(GameAction::DeclareAttackers {
                attacks,
                bands: vec![],
            })
            .expect("DeclareAttackers accepted")
            .events,
    );
    let deal_damage = |runner: &mut GameRunner, events: &mut Vec<GameEvent>| match runner
        .state()
        .waiting_for
        .clone()
    {
        WaitingFor::OrderTriggers { triggers, .. } => {
            let order: Vec<usize> = (0..triggers.len()).collect();
            events.extend(
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("OrderTriggers accepted")
                    .events,
            );
        }
        WaitingFor::DeclareBlockers { .. } => {
            events.extend(
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: blockers.clone(),
                    })
                    .expect("DeclareBlockers accepted")
                    .events,
            );
        }
        WaitingFor::Priority { .. } => {
            events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority accepted")
                    .events,
            );
        }
        other => panic!("unexpected prompt while driving Klaw combat: {other:?}"),
    };
    // Phase 1: reach the damage dealing.
    for _ in 0..32 {
        if events.iter().any(|event| {
            matches!(
                event,
                GameEvent::DamageDealt { source_id, .. } if *source_id == lead_attacker
            )
        }) {
            break;
        }
        deal_damage(runner, &mut events);
    }
    assert!(
        events.iter().any(|event| {
            matches!(
                event,
                GameEvent::DamageDealt { source_id, .. } if *source_id == lead_attacker
            )
        }),
        "the lead attacker dealt no damage"
    );
    // Phase 2: drain the stack (damage triggers resolve here).
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                events.extend(
                    runner
                        .act(GameAction::OrderTriggers { order })
                        .expect("OrderTriggers accepted")
                        .events,
                );
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return events;
                }
                events.extend(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("PassPriority accepted")
                        .events,
                );
            }
            other => panic!("unexpected prompt while draining Klaw combat: {other:?}"),
        }
    }
    panic!("Klaw combat did not resolve");
}

/// The combat drain breaks at whoever's priority comes first with an empty
/// stack, and `legal_actions` is scoped to that holder — so hand priority to
/// P0 first. One pass cannot advance the step: only successive passes by every
/// player do, and the drain never passes with an empty stack. 2-seat only.
fn ensure_p0_priority(runner: &mut GameRunner) {
    if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0) {
        return;
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    let phase = runner.state().phase;
    runner.act(GameAction::PassPriority).expect("pass to P0");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "a single pass hands priority to P0, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().phase,
        phase,
        "the handoff pass advances no step"
    );
}

/// Copied from `vulcan_mind_meld_exiler_plays.rs`: advance until `player` has
/// priority in their own precombat main phase on a later turn.
fn advance_to_main_of(runner: &mut GameRunner, player: PlayerId) {
    let start_turn = runner.state().turn_number;
    for _ in 0..2000 {
        let state = runner.state();
        if state.turn_number > start_turn
            && state.active_player == player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player: p } if p == player)
        {
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt while passing turns: {other:?}"),
        };
        runner.act(action).expect("turn passes");
    }
    panic!("did not reach {player:?}'s next main phase");
}

/// Copied from `issue_6102_ragavan_exile_cast.rs`: pass until P0 holds
/// priority in post-combat main with an empty stack.
fn advance_to_post_combat_main_with_p0_priority(runner: &mut GameRunner) {
    for _ in 0..16 {
        let state = runner.state();
        if state.phase == Phase::PostCombatMain
            && state.stack.is_empty()
            && matches!(&state.waiting_for, WaitingFor::Priority { player } if *player == P0)
        {
            return;
        }
        runner.pass_both_players();
    }
    panic!(
        "combat did not advance to P0 priority in postcombat main: phase={:?}, waiting={:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

/// Copied from `lasting_play_from_exile_permission.rs`: verbatim Oracle text
/// of Murder — the test needs a production removal path, not Murder itself.
const DESTROY_TARGET_CREATURE: &str = "Destroy target creature.";

/// Copied from `lasting_play_from_exile_permission.rs`: remove `victim` from
/// the battlefield by casting and resolving a removal spell, so the
/// battlefield-exit lifecycle actually runs. A direct zone move would skip the
/// lifecycle and make host-departure assertions vacuous.
fn destroy_via_removal_spell(runner: &mut GameRunner, removal: ObjectId, victim: ObjectId) {
    runner.cast(removal).target_object(victim).commit();
    runner.advance_until_stack_empty();
}

fn can_cast(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

fn can_play_land(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == id))
}

fn has_exile_top_event(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::ExileTop,
                ..
            }
        )
    })
}

/// T-K1: Klaw's combat-damage trigger exiles the damaged player's top card
/// face down (CR 406.3) and grants its controller a paid Play permission with
/// the any-type concession (CR 609.4b / CR 118.14 / CR 106.1b); the exiled
/// Spatial Contortion is cast with Swamps — black mana paying {C} through
/// "any type", which "any color" could not. Klaw itself is the printed
/// fixture face.
///
/// Entry: DeclareAttackers through the real combat pipeline. Boundary:
/// Priority with an empty stack after the granted cast resolves.
///
/// DISCRIMINATING ASSERTS: zone == Exile + face_down (no trigger => Library);
/// every recorded concession Some(AnyTypeOrColor) (lost rider => None);
/// exactly 2 Swamps tapped (no concession => unpayable {C} with Swamps);
/// wall 3/2 on the battlefield (the +3/-3 resolved); Klaw indestructible
/// (the exile-play fired the first trigger). Reach-guards: exactly-one
/// combat DamageDealt event, P1 life -3, P0 offered the cast, identically
/// priced hand copy not payable with Swamps.
#[test]
fn klaw_combat_damage_exiles_top_face_down_and_grants_paid_play_with_any_type_mana() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(2, 101);
    scenario.at_phase(Phase::PreCombatMain);
    let klaw = add_klaw(&mut scenario, db);
    scenario.add_card_to_library_top(P1, "P1 Deep Card");
    // Printed payload ({1}{C}): `add_real_card` appends to the library
    // bottom, so the copy is re-seated on top below.
    let contortion = scenario.add_real_card(P1, "Spatial Contortion", Zone::Library, db);
    let hand_contortion = scenario.add_real_card(P0, "Spatial Contortion", Zone::Hand, db);
    // A vanilla wall soaks the +3/-3 (5 toughness survives at 2).
    let wall = scenario.add_creature(P1, "P1 Wall", 0, 5).id();
    let swamps = two_swamps(&mut scenario);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    {
        let library = &mut runner
            .state_mut()
            .players
            .iter_mut()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library;
        library.retain(|&id| id != contortion);
        library.insert(0, contortion);
    }
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library[0],
        contortion,
        "setup: Spatial Contortion is P1's top card"
    );

    // Setup guards: Klaw attacks at once with deathtouch; the hand control is
    // identically priced; both Swamps start untapped.
    assert!(!runner.state().objects[&klaw].summoning_sick);
    assert!(runner.state().objects[&klaw].has_keyword(&Keyword::Deathtouch));
    assert_eq!(runner.state().objects[&hand_contortion].zone, Zone::Hand);
    assert_eq!(
        runner.state().objects[&hand_contortion].mana_cost,
        runner.state().objects[&contortion].mana_cost,
        "the hand control is identically priced"
    );
    assert!(swamps
        .iter()
        .all(|swamp| !runner.state().objects[swamp].tapped));

    let p1_life_before = runner.life(P1);
    let events = drive_combat_and_drain(&mut runner, vec![klaw], vec![]);
    ensure_p0_priority(&mut runner);

    // Guards: combat happened and the trigger's exile instruction executed.
    assert_damage_dealt(&events, klaw, TargetRef::Player(P1), 3, true);
    assert_eq!(
        runner.life(P1),
        p1_life_before - 3,
        "Klaw is 3 power, unblocked"
    );
    assert!(
        has_exile_top_event(&events),
        "the trigger's ExileTop instruction executed"
    );
    assert!(runner.state().stack.is_empty());

    // The damaged player's top card is exiled face down (CR 406.3).
    assert_eq!(runner.state().objects[&contortion].zone, Zone::Exile);
    assert!(
        runner.state().objects[&contortion].face_down,
        "exiled face down (CR 406.3)"
    );

    // The grant carries the any-type concession on every permission (CR 609.4b).
    let concessions = recorded_concessions(&runner, contortion);
    assert!(
        !concessions.is_empty()
            && concessions
                .iter()
                .all(|c| *c == Some(ManaSpendPermission::AnyTypeOrColor)),
        "every permission on the exiled card carries the any-type concession: {concessions:?}"
    );

    // Binding: P0 is offered the exiled card; P1 is not (granted to P0).
    assert!(
        can_cast(&runner, contortion),
        "P0 must be offered the exiled card"
    );
    assert!(
        !spell_objects_available_to_cast(runner.state(), P1).contains(&contortion),
        "P1 must not be offered P0's granted card"
    );
    // Concession scoping (CR 609.4b): the identically priced copy in P0's HAND
    // is not payable with Swamps — the rider covers only the exiled card, and
    // black mana cannot pay {C} without it (CR 106.1b).
    assert!(
        !can_cast(&runner, hand_contortion),
        "the hand {{1}}{{C}} copy is not payable with Swamps: the concession is scoped to the granted card"
    );

    // Paid cast: two Swamps pay {1}{C}; the +3/-3 resolves on the wall.
    assert!(
        legal_actions(runner.state()).iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == contortion)
        ),
        "the granted card must be offered as a legal cast with Swamps"
    );
    runner
        .cast(contortion)
        .target_object(wall)
        .payment_mode(CastPaymentMode::Auto)
        .commit();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&contortion].zone,
        Zone::Graveyard,
        "the granted instant resolved and went to its owner's graveyard"
    );
    let tapped = swamps
        .iter()
        .filter(|swamp| runner.state().objects[swamp].tapped)
        .count();
    assert_eq!(tapped, 2, "exactly two Swamps paid for {{1}}{{C}}");
    assert_eq!(runner.state().objects[&wall].zone, Zone::Battlefield);
    assert_eq!(
        (
            runner.state().objects[&wall].power(Reader::Outside),
            runner.state().objects[&wall].toughness(Reader::Outside)
        ),
        (Some(3), Some(2)),
        "Spatial Contortion resolved: the wall is 3/2"
    );

    // The exile-play fired Klaw's first trigger: indestructible until end of turn.
    assert!(
        runner.state().objects[&klaw].has_keyword(&Keyword::Indestructible),
        "casting from exile must fire 'whenever you play a card from exile'"
    );
}

/// T-K2: "play" authorizes the exiled land (CR 406.3a + CR 701.18b) with
/// normal land timing (CR 305.1): not during the combat the trigger resolved
/// in, playable on the post-combat main.
///
/// Entry: DeclareAttackers through the real combat pipeline. Boundary:
/// Priority with an empty stack after the land is played and the resulting
/// trigger resolves.
///
/// DISCRIMINATING ASSERTS: no land offer during combat (wrong timing => wrong
/// offer set); battlefield + controller P0 after the main-phase PlayLand;
/// Klaw indestructible (the land-play fired the first trigger). Reach-guards:
/// P1 life -3, ExileTop event, land exiled face down, land drop unused.
#[test]
fn klaw_play_permission_authorizes_the_exiled_land_after_combat() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(2, 102);
    scenario.at_phase(Phase::PreCombatMain);
    let klaw = add_klaw(&mut scenario, db);
    scenario.add_card_to_library_top(P1, "P1 Deep Card");
    let land = scenario.add_land_to_library_top(P1, "P1 Top Land").id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let p1_life_before = runner.life(P1);
    let events = drive_combat_and_drain(&mut runner, vec![klaw], vec![]);
    ensure_p0_priority(&mut runner);

    // Guards: the trigger fired and exiled the land face down.
    assert_eq!(runner.life(P1), p1_life_before - 3);
    assert!(has_exile_top_event(&events));
    assert_eq!(runner.state().objects[&land].zone, Zone::Exile);
    assert!(runner.state().objects[&land].face_down);
    assert!(runner.state().stack.is_empty());

    // Timing: still in combat, so the land is not yet playable.
    assert!(
        !matches!(
            runner.state().phase,
            Phase::PreCombatMain | Phase::PostCombatMain
        ),
        "the trigger resolved during combat, so timing is observable here"
    );
    assert!(
        !can_play_land(&runner, land),
        "a land is not playable during combat"
    );
    assert_eq!(
        runner.state().lands_played_this_turn,
        0,
        "the normal land drop is unused"
    );

    advance_to_post_combat_main_with_p0_priority(&mut runner);
    assert!(
        can_play_land(&runner, land),
        "CR 406.3a + CR 701.18b: 'play' authorizes the exiled land"
    );
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("play the exiled land");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&land].controller, P0);
    assert_eq!(runner.state().lands_played_this_turn, 1);
    assert!(
        runner.state().objects[&klaw].has_keyword(&Keyword::Indestructible),
        "playing the land from exile fires the first trigger"
    );
}

/// T-K4: creature damage fires nothing — `match_damage_done`'s player arm
/// rejects a creature recipient at its first branch, so the top card stays
/// and no exile instruction executes.
///
/// Entry: DeclareAttackers with a DeclareBlockers assignment through the real
/// combat pipeline. Boundary: Priority with an empty stack after damage.
///
/// DISCRIMINATING ASSERTS: top still Library; no EffectResolved{ExileTop}.
/// Reach-guards: Klaw tapped (it attacked), exactly-one combat DamageDealt to
/// the blocker, P1 life unchanged, blocker dead by deathtouch.
#[test]
fn klaw_creature_damage_fires_no_trigger() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(2, 104);
    scenario.at_phase(Phase::PreCombatMain);
    let klaw = add_klaw(&mut scenario, db);
    let blocker = scenario.add_creature(P1, "P1 Blocker", 1, 1).id();
    scenario.add_card_to_library_top(P1, "P1 Deep Card");
    let top = scenario
        .add_spell_to_library_top(P1, "P1 Top Spell", true)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    assert!(runner.state().objects[&klaw].has_keyword(&Keyword::Deathtouch));

    let p1_life_before = runner.life(P1);
    let events = drive_combat_and_drain(&mut runner, vec![klaw], vec![(blocker, klaw)]);
    ensure_p0_priority(&mut runner);

    // Guards: Klaw attacked and dealt combat damage to the blocker alone.
    assert!(runner.state().objects[&klaw].tapped, "Klaw attacked");
    assert_damage_dealt(&events, klaw, TargetRef::Object(blocker), 3, true);
    assert_eq!(runner.life(P1), p1_life_before, "blocked: no player damage");
    assert_eq!(
        runner.state().objects[&blocker].zone,
        Zone::Graveyard,
        "deathtouch kills the blocker"
    );

    // The trigger never fired: the top card stays, no exile executes.
    assert_eq!(runner.state().objects[&top].zone, Zone::Library);
    assert!(
        !has_exile_top_event(&events),
        "no trigger => no exile instruction"
    );
    assert!(runner.state().stack.is_empty());
}

/// T-K5: empty library — the trigger fires, exiles nothing, no error
/// (CR 609.3: an effect does as much as it can).
///
/// Entry and boundary: as T-K1. DISCRIMINATING ASSERTS: the ExileTop
/// instruction still executes (event present) while exile stays empty.
/// Reach-guards: P1 life -3, stack empty, Priority window.
#[test]
fn klaw_empty_library_trigger_resolves_without_error() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(2, 105);
    scenario.at_phase(Phase::PreCombatMain);
    let klaw = add_klaw(&mut scenario, db);
    // P1's library intentionally left empty.
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let p1_life_before = runner.life(P1);
    let events = drive_combat_and_drain(&mut runner, vec![klaw], vec![]);
    ensure_p0_priority(&mut runner);

    assert_eq!(
        runner.life(P1),
        p1_life_before - 3,
        "combat damage happened"
    );
    assert!(
        has_exile_top_event(&events),
        "CR 609.3: the trigger fires and its exile instruction executes"
    );
    assert!(
        runner
            .state()
            .objects
            .values()
            .all(|obj| obj.zone != Zone::Exile),
        "nothing exiled from the empty library"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// T-K6: the remains-exiled permission is NOT host-bound (Permanent): removing
/// Klaw leaves the granted cast intact. Ordering matters — Klaw dies BEFORE
/// any exile-play, else the first trigger would grant indestructible and the
/// removal would fail.
///
/// Entry: DeclareAttackers, then a production removal cast. Boundary:
/// Priority with an empty stack after the post-departure cast resolves.
///
/// DISCRIMINATING ASSERTS: still offered and castable after Klaw dies.
/// Reach-guards: Klaw in graveyard, card still exiled face down, Memnite on
/// the battlefield under P0.
#[test]
fn klaw_permission_survives_klaw_leaving_the_battlefield() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(2, 106);
    scenario.at_phase(Phase::PreCombatMain);
    let klaw = add_klaw(&mut scenario, db);
    scenario.add_card_to_library_top(P1, "P1 Deep Card");
    // Printed zero-cost payload (`add_real_card` appends to the library
    // bottom, so the copy is re-seated on top below).
    let gift = scenario.add_real_card(P1, "Memnite", Zone::Library, db);
    let removal = {
        let mut spell = scenario.add_spell_to_hand_from_oracle(
            P0,
            "Klaw Test Removal",
            true,
            DESTROY_TARGET_CREATURE,
        );
        spell.with_mana_cost(ManaCost::zero());
        spell.id()
    };
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    {
        let library = &mut runner
            .state_mut()
            .players
            .iter_mut()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library;
        library.retain(|&id| id != gift);
        library.insert(0, gift);
    }
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library[0],
        gift,
        "setup: Memnite is P1's top card"
    );

    let events = drive_combat_and_drain(&mut runner, vec![klaw], vec![]);
    ensure_p0_priority(&mut runner);
    assert!(has_exile_top_event(&events));
    assert_eq!(runner.state().objects[&gift].zone, Zone::Exile);

    // Destroy Klaw through the production removal path (the zone-exit
    // lifecycle runs, including the host-departure permission prune).
    destroy_via_removal_spell(&mut runner, removal, klaw);
    ensure_p0_priority(&mut runner);
    assert_eq!(
        runner.state().objects[&klaw].zone,
        Zone::Graveyard,
        "Klaw died to removal (no indestructible: nothing played from exile yet)"
    );
    assert_eq!(runner.state().objects[&gift].zone, Zone::Exile);
    assert!(
        runner.state().objects[&gift].face_down,
        "still exiled face down after Klaw left"
    );

    // Memnite is a creature: sorcery timing needs a main phase.
    advance_to_post_combat_main_with_p0_priority(&mut runner);

    // The permission outlives its host: still offered, still castable.
    assert!(
        can_cast(&runner, gift),
        "Permanent, not host-bound: the grant survives Klaw"
    );
    let card_id = runner.state().objects[&gift].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: gift,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the granted Memnite after Klaw died");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&gift].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&gift].controller, P0);
}

/// T-K7: the remains-exiled permission lingers across turns while the card
/// stays exiled (CR 611.2a) — Permanent, not UntilEndOfTurn.
///
/// Entry: DeclareAttackers, then turn advancement to P0's next main.
/// Boundary: Priority with an empty stack after the next-turn cast resolves.
///
/// DISCRIMINATING ASSERTS: offered and castable on a later turn.
/// Reach-guards: turn advanced, still exiled, Memnite on the battlefield
/// under P0.
#[test]
fn klaw_permission_lingers_into_later_turns() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(2, 107);
    scenario.at_phase(Phase::PreCombatMain);
    let klaw = add_klaw(&mut scenario, db);
    scenario.add_card_to_library_top(P1, "P1 Deep Card");
    // Printed zero-cost payload (`add_real_card` appends to the library
    // bottom, so the copy is re-seated on top below).
    let gift = scenario.add_real_card(P1, "Memnite", Zone::Library, db);
    // Draw-step insurance for the turn pass (P0 draws on the next turn).
    scenario.add_card_to_library_top(P0, "P0 Filler 1");
    scenario.add_card_to_library_top(P0, "P0 Filler 2");
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    {
        let library = &mut runner
            .state_mut()
            .players
            .iter_mut()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library;
        library.retain(|&id| id != gift);
        library.insert(0, gift);
    }
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library[0],
        gift,
        "setup: Memnite is P1's top card"
    );

    let start_turn = runner.state().turn_number;
    let events = drive_combat_and_drain(&mut runner, vec![klaw], vec![]);
    assert!(has_exile_top_event(&events));
    assert_eq!(runner.state().objects[&gift].zone, Zone::Exile);

    advance_to_main_of(&mut runner, P0);
    assert!(runner.state().turn_number > start_turn, "a later turn");
    assert_eq!(
        runner.state().objects[&gift].zone,
        Zone::Exile,
        "still exiled"
    );
    assert!(
        can_cast(&runner, gift),
        "CR 611.2a: the lingering grant is still live next turn"
    );
    let card_id = runner.state().objects[&gift].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: gift,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the granted Memnite next turn");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&gift].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&gift].controller, P0);
}

/// T-K8 (SHAPE): verbatim Klaw parses to DamageDone/CombatOnly/SelfRef/Player
/// + ExileTop{TriggeringPlayer, 1, Top, face-down} + Conceal{TrackedSet0} +
///   Grant{PlayFromExile{Permanent, Play, AnyType}, TrackedSet0} with zero
///   Unimplemented, and the PlayCard trigger stays intact. Guards the runtime
///   tests' input shape: if the parser moved, the green runtime tests below
///   would prove the wrong text.
#[test]
fn klaw_combat_trigger_parses_to_damage_done_exile_top_grant_shape() {
    let parsed = parse_oracle_text(
        KLAW_VERBATIM,
        "Klaw, Master of Sound",
        &["Deathtouch".to_string()],
        &["Legendary".to_string(), "Creature".to_string()],
        &[
            "Elemental".to_string(),
            "Rogue".to_string(),
            "Villain".to_string(),
        ],
    );
    let dbg = format!("{parsed:#?}");
    assert!(
        !dbg.contains("Unimplemented"),
        "Klaw must parse with zero Unimplemented nodes; got:\n{dbg}"
    );

    // Sibling intact: the 'play a card from exile' trigger survives.
    assert!(
        parsed
            .triggers
            .iter()
            .any(|t| t.mode == TriggerMode::PlayCard),
        "the PlayCard trigger must survive; got:\n{dbg}"
    );

    let trigger = parsed
        .triggers
        .iter()
        .find(|t| t.mode == TriggerMode::DamageDone)
        .expect("a DamageDone trigger must be present");
    assert_eq!(
        trigger.damage_kind,
        DamageKindFilter::CombatOnly,
        "combat damage only;\n{dbg}"
    );
    assert_eq!(
        trigger.valid_source,
        Some(TargetFilter::SelfRef),
        "'Klaw deals' binds the source;\n{dbg}"
    );
    assert_eq!(
        trigger.valid_target,
        Some(TargetFilter::Player),
        "'to a player' gates the recipient;\n{dbg}"
    );

    let exec = trigger
        .execute
        .as_deref()
        .expect("the trigger must have a body");
    match &*exec.effect {
        Effect::ExileTop {
            player,
            count,
            position,
            face_down,
            ..
        } => {
            assert_eq!(
                *player,
                TargetFilter::TriggeringPlayer,
                "'that player's library';\n{dbg}"
            );
            assert_eq!(*count, QuantityExpr::Fixed { value: 1 }, "one card;\n{dbg}");
            assert_eq!(*position, LibraryPosition::Top, "top of library;\n{dbg}");
            assert!(*face_down, "face down (CR 406.3);\n{dbg}");
        }
        other => panic!("expected ExileTop head, got {other:?}"),
    }
    // CR 406.3: the look-then-exile fold chains a conceal on the just-published
    // exiled card (rebinding the erased look) ahead of the play permission.
    let sub = exec
        .sub_ability
        .as_deref()
        .expect("the conceal must attach as a sub-ability");
    assert!(
        matches!(
            &*sub.effect,
            Effect::HideawayConceal {
                target: TargetFilter::TrackedSet { .. },
                grantee: Some(PermissionGrantee::ObjectExiler),
            }
        ),
        "the immediate sub-ability must be the HideawayConceal look grant; got {:?}",
        sub.effect
    );
    let grant = sub
        .sub_ability
        .as_deref()
        .expect("the play permission must attach under the conceal");
    match &*grant.effect {
        Effect::GrantCastingPermission {
            permission:
                CastingPermission::PlayFromExile {
                    duration,
                    mode,
                    mana_spend_permission,
                    ..
                },
            target,
            ..
        } => {
            assert_eq!(
                *duration,
                Duration::Permanent,
                "'as long as it remains exiled';\n{dbg}"
            );
            assert_eq!(
                *mode,
                CardPlayMode::Play,
                "'play' (CR 701.18b), not cast-only;\n{dbg}"
            );
            assert_eq!(
                *mana_spend_permission,
                Some(ManaSpendPermission::AnyTypeOrColor),
                "the any-type rider;\n{dbg}"
            );
            assert_eq!(
                *target,
                TargetFilter::TrackedSet {
                    id: TrackedSetId(0)
                },
                "'it' binds the exiled card;\n{dbg}"
            );
        }
        other => panic!("expected GrantCastingPermission PlayFromExile, got {other:?}"),
    }
    assert!(
        !grant.optional,
        "a stated-lifetime grant is no resolution offer"
    );
}

/// T-K9: the remains-exiled permission ends when the granted card leaves
/// exile (CR 400.7: a zone change makes a new object with no memory of its
/// previous existence; CR 611.2a: the grant lasts "for as long as it remains
/// exiled"). Klaw exiles Dryad Arbor, P0 plays it from exile, P0 removes it
/// with Swords to Plowshares (re-exiling it), and on P0's next main — with a
/// land drop available — the old grant no longer offers it.
///
/// Entry: DeclareAttackers, PlayLand, then a removal cast, all through the
/// real pipelines. Boundary: Priority with an empty stack on P0's next main.
///
/// DISCRIMINATING ASSERTS: offered before the removal (positive control, so
/// the later negative is not vacuous); not offered after the zone change +
/// turn pass (a lingering grant fails here). Reach-guards: P1 life -3,
/// ExileTop event, Arbor enters under P0, Swords life gain +1 proving the
/// removal resolved, drop available next turn.
#[test]
fn klaw_grant_ends_when_the_granted_card_leaves_exile() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(2, 108);
    scenario.at_phase(Phase::PreCombatMain);
    let klaw = add_klaw(&mut scenario, db);
    scenario.add_card_to_library_top(P1, "P1 Deep Card");
    // Printed payload + removal (`add_real_card` appends to the library
    // bottom, so the Arbor is re-seated on top below).
    let arbor = scenario.add_real_card(P1, "Dryad Arbor", Zone::Library, db);
    let swords = scenario.add_real_card(P0, "Swords to Plowshares", Zone::Hand, db);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    // Draw-step insurance for the turn pass.
    scenario.add_card_to_library_top(P0, "P0 Filler 1");
    scenario.add_card_to_library_top(P0, "P0 Filler 2");
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    {
        let library = &mut runner
            .state_mut()
            .players
            .iter_mut()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library;
        library.retain(|&id| id != arbor);
        library.insert(0, arbor);
    }
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library[0],
        arbor,
        "setup: Dryad Arbor is P1's top card"
    );

    let p1_life_before = runner.life(P1);
    let p0_life_before = runner.life(P0);
    let events = drive_combat_and_drain(&mut runner, vec![klaw], vec![]);
    ensure_p0_priority(&mut runner);

    // Guards: the trigger fired and exiled the Arbor face down.
    assert_eq!(runner.life(P1), p1_life_before - 3);
    assert!(has_exile_top_event(&events));
    assert_eq!(runner.state().objects[&arbor].zone, Zone::Exile);
    assert!(runner.state().objects[&arbor].face_down);
    assert!(runner.state().stack.is_empty());

    // Onto the battlefield via the grant (post-combat main, as T-K2).
    advance_to_post_combat_main_with_p0_priority(&mut runner);
    assert!(
        can_play_land(&runner, arbor),
        "positive control: the exiled Arbor is offered before removal"
    );
    let card_id = runner.state().objects[&arbor].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: arbor,
            card_id,
        })
        .expect("play the exiled Arbor");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&arbor].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&arbor].controller, P0);
    assert_eq!(runner.state().lands_played_this_turn, 1);
    ensure_p0_priority(&mut runner);

    // Swords to Plowshares ({W}) exiles the Arbor; P0 gains 1 (Arbor is 1/1).
    runner
        .cast(swords)
        .target_object(arbor)
        .payment_mode(CastPaymentMode::Auto)
        .commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&arbor].zone, Zone::Exile);
    assert_eq!(
        runner.life(P0),
        p0_life_before + 1,
        "Swords exiled the 1/1 Arbor; P0 gains 1"
    );
    assert!(
        runner.state().objects[&plains].tapped,
        "{{W}} was paid for Swords"
    );

    // Next main phase with a land drop available: the re-exiled Arbor is a
    // new object (CR 400.7) and the old grant must not offer it (CR 611.2a).
    advance_to_main_of(&mut runner, P0);
    assert_eq!(
        runner.state().lands_played_this_turn,
        0,
        "land drop available: a live grant would offer the Arbor"
    );
    let new_arbor = runner
        .state()
        .objects
        .iter()
        .find(|(_, obj)| obj.name == "Dryad Arbor" && obj.zone == Zone::Exile)
        .map(|(id, _)| *id)
        .expect("the re-exiled Arbor is in exile");
    assert!(
        !can_play_land(&runner, new_arbor),
        "the old grant must not offer the re-exiled Arbor"
    );
}
