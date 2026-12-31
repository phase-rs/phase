//! Regression (#9213): Predators' Hour — "Until end of turn, creatures you
//! control gain menace and "Whenever this creature deals combat damage to a
//! player, exile the top card of that player's library face down. You may look
//! at and play that card for as long as it remains exiled, and you may spend
//! mana as though it were mana of any color to cast that spell."" — granted
//! only menace. The trailing-duration scan started inside the quoted ability,
//! read "for as long as it remains exiled, …" as the granting clause's
//! duration and cut the quote in half, so the granted trigger (with its grant
//! and concession) was lost; coverage showed only generic swallow warnings.
//!
//! Fix: a duration that starts inside a quoted granted ability is that
//! ability's own text (CR 113.1a). The test drives the real cast, combat
//! damage and trigger, then casts the exiled {G} sorcery with a Swamp
//! (CR 609.4b).
//!
//! Predators' Hour's confirmed-misparse census row is released: the parse
//! carries the look-and-play grant inside the quoted trigger, and the tests
//! below witness the clauses the earlier test did not.
//!
//! - CR 603.3a: the granted trigger is controlled by the attacker's
//!   controller, so that player is the grantee.
//! - CR 406.3: a face-down exiled card can be examined only when instructions
//!   allow it; only the grantee may look at the exiled card.
//! - CR 611.2a: "until end of turn" bounds the grant of menace and the
//!   trigger; the play permission lasts as its own text states, "for as long
//!   as it remains exiled".

use engine::ai_support::legal_actions;
use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_gaps;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{CardPlayMode, CastingPermission, Duration, ManaSpendPermission};
use engine::types::actions::GameAction;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const PREDATORS_HOUR_KEY: &str = "predators' hour";

const PREDATORS_HOUR: &str = "Until end of turn, creatures you control gain menace and \
\"Whenever this creature deals combat damage to a player, exile the top card of that player's \
library face down. You may look at and play that card for as long as it remains exiled, and you \
may spend mana as though it were mana of any color to cast that spell.\"";

/// The board after the Bears, under Predators' Hour, dealt combat damage to P1
/// and the granted trigger resolved.
struct AfterCombatDamage {
    runner: GameRunner,
    attacker: ObjectId,
    green: ObjectId,
    p1_fillers: Vec<ObjectId>,
    own_fillers: Vec<ObjectId>,
    swamps: [ObjectId; 2],
}

/// Casts Predators' Hour, attacks P1 with the Bears and deals combat damage.
fn cast_hour_and_deal_combat_damage() -> AfterCombatDamage {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let p1_fillers: Vec<ObjectId> = (0..5)
        .map(|i| scenario.add_card_to_library_top(P1, &format!("Filler {i}")))
        .collect();
    let green = {
        let mut b = scenario.add_spell_to_library_top(P1, "Green Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    };
    let own_fillers: Vec<ObjectId> = (0..5)
        .map(|i| scenario.add_card_to_library_top(P0, &format!("Own Filler {i}")))
        .collect();
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let swamps = [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    let hour = {
        let mut b =
            scenario.add_spell_to_hand_from_oracle(P0, "Predators' Hour", false, PREDATORS_HOUR);
        b.with_mana_cost(ManaCost::default());
        b.id()
    };
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&hour].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: hour,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CastSpell accepted");
    runner.resolve_top();
    assert!(
        runner.state().objects[&attacker].has_keyword(&Keyword::Menace),
        "reach guard: the spell resolved and granted menace"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("DeclareAttackers accepted");
    let outcome = runner.combat_damage();
    assert_eq!(outcome.life_delta(P1), -2, "the Bears dealt combat damage");

    assert_eq!(
        runner.state().objects[&green].zone,
        Zone::Exile,
        "the granted trigger exiled the top card of the damaged player's library"
    );
    assert!(runner.state().objects[&green].face_down, "exiled face down");

    AfterCombatDamage {
        runner,
        attacker,
        green,
        p1_fillers,
        own_fillers,
        swamps,
    }
}

#[test]
fn granted_trigger_exiles_and_lets_the_card_be_cast_with_any_color() {
    let AfterCombatDamage {
        mut runner,
        green,
        swamps,
        ..
    } = cast_hour_and_deal_combat_damage();

    runner.advance_to_phase(Phase::PostCombatMain);
    assert!(
        legal_actions(runner.state()).iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == green)
        ),
        "the exiled card is offered as a legal cast with Swamps"
    );
    let card_id = runner.state().objects[&green].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: green,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the exiled card is cast with a Swamp");
    for _ in 0..10 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority accepted");
            }
            other => panic!("unexpected prompt while the exiled card resolves: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().objects[&green].zone,
        Zone::Graveyard,
        "the sorcery resolved into its owner's graveyard"
    );
    assert_eq!(
        swamps
            .iter()
            .filter(|swamp| runner.state().objects[swamp].tapped)
            .count(),
        1,
        "exactly one Swamp paid for {{G}}"
    );
}

/// Exactly one play grant: to the attacker's controller, lasting while the
/// card stays exiled, for playing lands as well as casting spells, with the
/// "any color" payment rider.
fn assert_single_any_color_grant(state: &GameState, card: ObjectId) {
    let grants: Vec<&CastingPermission> = state.objects[&card]
        .casting_permissions
        .iter()
        .filter(|permission| matches!(permission, CastingPermission::PlayFromExile { .. }))
        .collect();
    assert_eq!(
        grants.len(),
        1,
        "exactly one play grant on {card:?}; got {grants:?}"
    );
    assert!(
        matches!(
            grants[0],
            CastingPermission::PlayFromExile {
                granted_to: P0,
                duration: Duration::Permanent,
                mode: CardPlayMode::Play,
                mana_spend_permission: Some(ManaSpendPermission::AnyColor),
                ..
            }
        ),
        "the grant is the attacker's controller's any-color play permission; got {:?}",
        grants[0]
    );
}

fn card_name_seen_by(state: &GameState, viewer: PlayerId, card: ObjectId) -> String {
    filter_state_for_viewer(state, viewer).objects[&card]
        .name
        .clone()
}

/// CR 603.3a + CR 406.3: "You may look at and play that card" grants exactly
/// one permission to the attacker's controller, who alone may look at the card.
#[test]
fn granted_trigger_grants_one_look_and_play_permission_to_the_attacker_controller() {
    let after = cast_hour_and_deal_combat_damage();
    let state = after.runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the granted trigger resolved completely; waiting_for = {:?}",
        state.waiting_for
    );

    assert_single_any_color_grant(state, after.green);
    assert_eq!(card_name_seen_by(state, P0, after.green), "Green Sorcery");
    assert_eq!(
        card_name_seen_by(state, P1, after.green),
        "Hidden Card",
        "the owner may not look at the card exiled face down"
    );
    for card in after.p1_fillers.iter().chain(after.own_fillers.iter()) {
        assert_eq!(
            state.objects[card].zone,
            Zone::Library,
            "{card:?} was never exiled"
        );
        assert!(state.objects[card].casting_permissions.is_empty());
    }
}

/// CR 611.2a: "until end of turn" ends menace and the granted trigger, but the
/// play permission lasts "for as long as it remains exiled".
#[test]
fn look_and_play_permission_outlives_the_until_end_of_turn_grant() {
    let AfterCombatDamage {
        mut runner,
        attacker,
        green,
        ..
    } = cast_hour_and_deal_combat_damage();
    assert_eq!(
        runner.state().objects[&attacker].trigger_definitions.len(),
        1,
        "reach guard: the Bears carry the granted trigger this turn"
    );

    runner.advance_to_phase(Phase::Upkeep);
    let state = runner.state();
    assert_eq!(
        (state.active_player, state.phase),
        (P1, Phase::Upkeep),
        "reach guard: the next turn began"
    );
    assert!(
        !state.objects[&attacker].has_keyword(&Keyword::Menace),
        "the until-end-of-turn effect ended"
    );
    assert!(
        state.objects[&attacker].trigger_definitions.is_empty(),
        "the granted trigger ended with the turn"
    );
    assert_eq!(state.objects[&green].zone, Zone::Exile);
    assert_single_any_color_grant(state, green);
    assert_eq!(card_name_seen_by(state, P0, green), "Green Sorcery");
}

/// The census row is released: Predators' Hour's committed fixture face
/// reports no coverage gap, and the census stamp alone would bring it back.
#[test]
fn predators_hour_census_row_is_released_and_reports_no_gap() {
    assert_eq!(
        ConfirmedMisparses::committed().class_of(PREDATORS_HOUR_KEY),
        None
    );

    let fixture = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut face = fixture
        .get_face_by_name(PREDATORS_HOUR_KEY)
        .unwrap()
        .clone();
    assert_eq!(face.metadata.confirmed_misparse, None);
    assert!(
        card_face_gaps(&face).is_empty(),
        "gaps: {:?}",
        card_face_gaps(&face)
    );

    let restored = ConfirmedMisparses::parse(&format!(
        "face = [{{ key = \"{PREDATORS_HOUR_KEY}\", class = \"missing_effect\", clauses = [\"You may look at and play that card for as long as it remains exiled\"] }}]"
    ))
    .unwrap();
    assert_eq!(
        restored.stamp_all([(PREDATORS_HOUR_KEY, &mut face)]).marked,
        1
    );
    assert_eq!(card_face_gaps(&face), ["Misparse:missing_effect"]);
}
