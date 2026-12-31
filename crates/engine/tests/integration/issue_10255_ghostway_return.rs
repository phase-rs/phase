//! Issue #10255: "Return those cards to the battlefield … at the beginning of
//! the next end step" must return the cards its own spell or ability exiled.
//!
//! Verbatim Oracle text (MTGJSON 5.3.0+20261124):
//! - Ghostway: "Exile each creature you control. Return those cards to the
//!   battlefield under their owner's control at the beginning of the next end
//!   step." — no targets.
//! - Yorion, Sky Nomad: "When Yorion enters, exile any number of other nonland
//!   permanents you own and control. Return those cards to the battlefield at
//!   the beginning of the next end step." — chosen on resolution.
//! - Eerie Interlude: "Exile any number of target creatures you control. Return
//!   those cards …" — targeted.
//!
//! CR 603.7a: the return is a delayed triggered ability created as the spell or
//! ability resolves. CR 608.2c: "those cards" are the cards its earlier
//! instruction exiled, possibly none. CR 603.7c + CR 400.7: a card that has left
//! exile since is a new object and isn't returned, even if it was exiled again.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef, TrackedSetId};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const GHOSTWAY: &str = "Exile each creature you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";
const YORION: &str = "Companion — Your starting deck contains at least twenty cards more than the minimum deck size. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nFlying\nWhen Yorion enters, exile any number of other nonland permanents you own and control. Return those cards to the battlefield at the beginning of the next end step.";
const EERIE_INTERLUDE: &str = "Exile any number of target creatures you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";
const RECKLESS_IMPULSE: &str = "Exile the top two cards of your library. Until the end of your next turn, you may play those cards.";
const LIBRARY: [&str; 4] = ["L1", "L2", "L3", "L4"];

/// P0's precombat main phase, with both libraries stocked.
fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_library_top(P1, &LIBRARY);
    scenario
}

/// A {2}{W} instant in P0's hand with the three Plains that pay for it.
fn add_white_instant(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, oracle)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 2,
        })
        .id()
}

/// Yorion in P0's hand with the five Plains that pay {3}{W/U}{W/U}.
fn add_yorion(scenario: &mut GameScenario) -> ObjectId {
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario
        .add_creature_to_hand_from_oracle(P0, "Yorion, Sky Nomad", 4, 5, YORION)
        .as_legendary()
        .with_subtypes(vec!["Bird", "Serpent"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue, ManaCostShard::WhiteBlue],
            generic: 3,
        })
        .id()
}

/// Reckless Impulse in P0's hand with the two Mountains that pay for it.
fn add_reckless_impulse(scenario: &mut GameScenario) -> ObjectId {
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    scenario
        .add_spell_to_hand_from_oracle(P0, "Reckless Impulse", false, RECKLESS_IMPULSE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id()
}

/// Resolve Reckless Impulse and return the set of exiled cards it published,
/// the older set a later empty exile must not pick up.
fn publish_foreign_set(
    runner: &mut GameRunner,
    impulse: ObjectId,
) -> (TrackedSetId, [ObjectId; 2]) {
    runner.cast(impulse).resolve();
    let (id, cards) = runner
        .state()
        .tracked_object_sets
        .iter()
        .find(|(_, cards)| !cards.is_empty())
        .map(|(id, cards)| (*id, cards.clone()))
        .expect("reach: Reckless Impulse published its exiled cards");
    let cards: [ObjectId; 2] = cards.try_into().expect("Reckless Impulse exiled two cards");
    assert_zones(runner, &cards, Zone::Exile);
    (id, cards)
}

/// Cast Yorion and stop at its enters-trigger's "any number of" choice,
/// returning the permanents it offers.
fn cast_yorion_to_choice(runner: &mut GameRunner, yorion: ObjectId) -> Vec<ObjectId> {
    runner.cast(yorion).commit();
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(player, P0, "Yorion's controller chooses");
                assert_zones(runner, &[yorion], Zone::Battlefield);
                return cards;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward Yorion's trigger");
            }
            other => panic!("unexpected prompt before Yorion's choice: {other:?}"),
        }
    }
    panic!("reach: Yorion's trigger never asked which permanents to exile");
}

/// Exactly one return is pending, created by `source`, and it names a set that
/// `source` itself published, empty and distinct from `foreign_set`.
fn assert_return_binds_own_empty_set(
    runner: &GameRunner,
    source: ObjectId,
    foreign_set: TrackedSetId,
) {
    let state = runner.state();
    assert_eq!(state.delayed_triggers.len(), 1, "reach: one return pending");
    let delayed = &state.delayed_triggers[0];
    assert_eq!(delayed.source_id, source);
    let Effect::ChangeZoneAll {
        target: TargetFilter::TrackedSet { id },
        ..
    } = &delayed.ability.effect
    else {
        panic!(
            "expected a return bound to the exiled set: {:?}",
            delayed.ability.effect
        );
    };
    assert_ne!(*id, foreign_set, "CR 608.2c: not an earlier spell's cards");
    assert!(
        state
            .tracked_object_sets
            .get(id)
            .expect("reach: the exile published a set")
            .is_empty(),
        "nothing was exiled, so \"those cards\" is no cards"
    );
}

/// Exactly one return is pending, created by `source`, binding a published
/// tracked set with `expected_members` and pinning each member's exile arrival.
fn assert_return_binds_set_with_pins(
    runner: &GameRunner,
    source: ObjectId,
    expected_members: &[ObjectId],
) {
    let state = runner.state();
    assert_eq!(state.delayed_triggers.len(), 1, "reach: one return pending");
    let delayed = &state.delayed_triggers[0];
    assert_eq!(delayed.source_id, source);
    let Effect::ChangeZoneAll {
        origin: Some(Zone::Exile),
        destination: Zone::Battlefield,
        target: TargetFilter::TrackedSet { id },
        ..
    } = &delayed.ability.effect
    else {
        panic!(
            "expected a return bound to the exiled set: {:?}",
            delayed.ability.effect
        );
    };
    let mut actual_members = state
        .tracked_object_sets
        .get(id)
        .expect("reach: the exile published a set")
        .clone();
    let mut expected = expected_members.to_vec();
    actual_members.sort_unstable();
    expected.sort_unstable();
    assert_eq!(
        actual_members, expected,
        "tracked set {id:?} must contain the exact exiled cards"
    );

    let mut expected_pins: Vec<ObjectIncarnationRef> = expected_members
        .iter()
        .map(|obj| ObjectIncarnationRef::of(*obj, state.objects[obj].incarnation))
        .collect();
    let mut actual_pins = delayed.ability.target_incarnations.clone();
    expected_pins.sort_by_key(|pin| pin.object_id);
    actual_pins.sort_by_key(|pin| pin.object_id);
    assert_eq!(
        actual_pins, expected_pins,
        "CR 603.7c: delayed return must pin each exiled arrival's incarnation"
    );
}

/// Advance to this turn's end step and resolve the one delayed return there.
fn resolve_end_step_return(runner: &mut GameRunner) {
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "CR 603.7a: the end-step return is created"
    );
    let turn = runner.state().turn_number;
    runner.advance_to_end_step();
    // Combat only stops the advance while P0 still has a creature able to attack.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner.declare_attackers(&[]).expect("attack with nothing");
        runner.advance_to_end_step();
    }
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the delayed return is on the stack"
    );
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert!(state.delayed_triggers.is_empty());
    assert!(state.stack.is_empty());
    assert_eq!((state.turn_number, state.phase), (turn, Phase::End));
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the end-step return completes at Priority, got {:?}",
        state.waiting_for
    );
}

/// Stage "Pull from Eternity" and "Cremate" in P0's hand with the Plains and
/// Swamp needed to cast them.
fn add_reexile_spells(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let db = crate::support::shared_card_db().expect("integration card fixture loads");
    let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db);
    let cremate = scenario.add_real_card(P0, "Cremate", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::Black);
    (pull, cremate)
}

/// Move an exiled card to its owner's graveyard with Pull from Eternity and
/// back to exile with Cremate, producing a new object (CR 603.7c + CR 400.7).
fn reexile_via_pull_and_cremate(
    runner: &mut GameRunner,
    pull: ObjectId,
    cremate: ObjectId,
    card: ObjectId,
) {
    let before_incarnation = runner.state().objects[&card].incarnation;
    runner
        .cast(pull)
        .target_object(card)
        .resolve()
        .assert_zone(&[card], Zone::Graveyard);
    runner
        .cast(cremate)
        .target_object(card)
        .resolve()
        .assert_zone(&[card], Zone::Exile);
    assert!(
        runner.state().objects[&card].incarnation > before_incarnation,
        "CR 400.7: leaving exile and returning via Pull from Eternity + Cremate must advance incarnation"
    );
}

fn assert_zones(runner: &GameRunner, cards: &[ObjectId], zone: Zone) {
    for card in cards {
        let object = &runner.state().objects[card];
        assert_eq!(object.zone, zone, "{} ({card:?})", object.name);
    }
}

fn assert_returned_under(runner: &GameRunner, card: ObjectId, owner: PlayerId) {
    assert_zones(runner, &[card], Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&card].controller,
        owner,
        "{card:?} returns under its owner's control"
    );
}

/// CR 603.7a + CR 608.2c: every card Ghostway exiled returns at the next end
/// step under its owner's control. CR 111.7: an exiled token ceases to exist.
#[test]
fn issue_10255_ghostway_returns_exiled_creatures_at_next_end_step() {
    let mut scenario = main_phase();
    let ghostway = add_white_instant(&mut scenario, "Ghostway", GHOSTWAY);
    let own_a = scenario.add_vanilla(P0, 2, 2);
    let own_b = scenario.add_vanilla(P0, 3, 3);
    // Owned by P1, controlled by P0: exiled by Ghostway, returns under P1.
    let borrowed = scenario
        .add_creature(P1, "Borrowed", 1, 1)
        .controlled_by(P0)
        .id();
    let token = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let opponents = scenario.add_vanilla(P1, 4, 4);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&token)
        .expect("the token exists")
        .is_token = true;
    let token_on_battlefield =
        |runner: &GameRunner| runner.battlefield_names().iter().any(|i| i == "Soldier");
    assert!(token_on_battlefield(&runner));

    let outcome = runner.cast(ghostway).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Ghostway resolves, got {:?}",
        outcome.final_waiting_for()
    );
    assert_zones(&runner, &[own_a, own_b, borrowed], Zone::Exile);
    assert_zones(&runner, &[opponents], Zone::Battlefield);
    assert!(!token_on_battlefield(&runner), "the token was exiled");
    assert!(
        !runner.state().objects.contains_key(&token),
        "CR 111.7 + CR 704.5d: exiled token ID {token:?} must cease to exist, not remain in exile"
    );

    resolve_end_step_return(&mut runner);

    assert_returned_under(&runner, own_a, P0);
    assert_returned_under(&runner, own_b, P0);
    assert_returned_under(&runner, borrowed, P1);
    assert_zones(&runner, &[opponents], Zone::Battlefield);
    assert!(
        !token_on_battlefield(&runner),
        "CR 111.7: the exiled token ceased to exist and isn't returned"
    );
    assert!(
        !runner.state().objects.contains_key(&token),
        "CR 111.7 + CR 704.5d: exiled token ID {token:?} must cease to exist, not remain in exile"
    );
}

/// CR 603.7c + CR 400.7: a card that left exile and was exiled again is a new
/// object, so only the card still in exile from Ghostway returns.
#[test]
fn ghostway_return_skips_a_card_exiled_again() {
    let mut scenario = main_phase();
    let ghostway = add_white_instant(&mut scenario, "Ghostway", GHOSTWAY);
    let (pull, cremate) = add_reexile_spells(&mut scenario);
    let stays_exiled = scenario.add_vanilla(P0, 2, 2);
    let reexiled = scenario.add_vanilla(P0, 3, 3);
    let mut runner = scenario.build();

    runner.cast(ghostway).resolve();
    assert_zones(&runner, &[stays_exiled, reexiled], Zone::Exile);
    reexile_via_pull_and_cremate(&mut runner, pull, cremate, reexiled);

    resolve_end_step_return(&mut runner);

    assert_returned_under(&runner, stays_exiled, P0);
    assert_zones(&runner, &[reexiled], Zone::Exile);
}

/// CR 608.2c: with no creatures to exile, "those cards" is no cards, not the
/// cards an earlier spell exiled.
#[test]
fn ghostway_exiling_nothing_does_not_return_an_earlier_spells_cards() {
    let mut scenario = main_phase();
    let impulse = add_reckless_impulse(&mut scenario);
    let ghostway = add_white_instant(&mut scenario, "Ghostway", GHOSTWAY);
    let mut runner = scenario.build();

    let (foreign_set, foreign_cards) = publish_foreign_set(&mut runner, impulse);
    runner.cast(ghostway).resolve();
    assert_zones(&runner, &[ghostway], Zone::Graveyard);
    assert_return_binds_own_empty_set(&runner, ghostway, foreign_set);

    resolve_end_step_return(&mut runner);

    assert_zones(&runner, &foreign_cards, Zone::Exile);
}

/// CR 608.2c: Yorion's "those cards" are the permanents chosen as its trigger
/// resolves. Only permanents P0 both owns and controls can be chosen.
#[test]
fn yorion_returns_the_permanents_chosen_on_resolution() {
    let mut scenario = main_phase();
    let yorion = add_yorion(&mut scenario);
    let chosen = scenario.add_vanilla(P0, 2, 2);
    let unchosen = scenario.add_vanilla(P0, 3, 3);
    let borrowed = scenario
        .add_creature(P1, "Borrowed", 1, 1)
        .controlled_by(P0)
        .id();
    let mut runner = scenario.build();

    let mut offered = cast_yorion_to_choice(&mut runner, yorion);
    offered.sort();
    assert_eq!(
        offered,
        [chosen, unchosen],
        "neither Yorion itself nor the permanent P1 owns is offered"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("exile the chosen permanent");
    assert_zones(&runner, &[chosen], Zone::Exile);
    assert_zones(&runner, &[unchosen, borrowed, yorion], Zone::Battlefield);

    resolve_end_step_return(&mut runner);

    assert_returned_under(&runner, chosen, P0);
    assert_zones(&runner, &[unchosen, borrowed, yorion], Zone::Battlefield);
}

/// CR 608.2c: "any number" includes zero, and Yorion exiling nothing must not
/// return the cards an earlier spell exiled.
#[test]
fn yorion_choosing_nothing_does_not_return_an_earlier_spells_cards() {
    let mut scenario = main_phase();
    let impulse = add_reckless_impulse(&mut scenario);
    let yorion = add_yorion(&mut scenario);
    let unchosen = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();

    let (foreign_set, foreign_cards) = publish_foreign_set(&mut runner, impulse);
    assert_eq!(cast_yorion_to_choice(&mut runner, yorion), [unchosen]);
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("choose no permanents");
    assert_return_binds_own_empty_set(&runner, yorion, foreign_set);

    resolve_end_step_return(&mut runner);

    assert_zones(&runner, &foreign_cards, Zone::Exile);
    assert_zones(&runner, &[unchosen, yorion], Zone::Battlefield);
}

/// CR 603.7c + CR 400.7: a permanent Yorion exiled that left exile and was
/// exiled again before the end step is a new object, so only the untouched
/// exile arrival returns.
#[test]
fn yorion_return_skips_a_card_exiled_again() {
    let mut scenario = main_phase();
    let yorion = add_yorion(&mut scenario);
    let (pull, cremate) = add_reexile_spells(&mut scenario);
    let stays_exiled = scenario.add_vanilla(P0, 2, 2);
    let reexiled = scenario.add_vanilla(P0, 3, 3);
    let mut runner = scenario.build();

    let mut offered = cast_yorion_to_choice(&mut runner, yorion);
    offered.sort();
    assert_eq!(offered, [stays_exiled, reexiled]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![stays_exiled, reexiled],
        })
        .expect("exile both chosen permanents");
    assert_zones(&runner, &[stays_exiled, reexiled], Zone::Exile);
    assert_zones(&runner, &[yorion], Zone::Battlefield);
    assert_return_binds_set_with_pins(&runner, yorion, &[stays_exiled, reexiled]);

    reexile_via_pull_and_cremate(&mut runner, pull, cremate, reexiled);

    resolve_end_step_return(&mut runner);

    assert_returned_under(&runner, stays_exiled, P0);
    assert_zones(&runner, &[reexiled], Zone::Exile);
    assert_zones(&runner, &[yorion], Zone::Battlefield);
}

/// CR 608.2c + CR 603.7c: Eerie Interlude's exiled targets return, except the
/// one that was exiled again; an untargeted creature never moves.
#[test]
fn eerie_interlude_returns_its_targets_still_in_exile() {
    let mut scenario = main_phase();
    let interlude = add_white_instant(&mut scenario, "Eerie Interlude", EERIE_INTERLUDE);
    let (pull, cremate) = add_reexile_spells(&mut scenario);
    let stays_exiled = scenario.add_vanilla(P0, 2, 2);
    let reexiled = scenario.add_vanilla(P0, 3, 3);
    let untargeted = scenario.add_vanilla(P0, 4, 4);
    let mut runner = scenario.build();

    runner
        .cast(interlude)
        .target_objects(&[stays_exiled, reexiled])
        .resolve();
    assert_zones(&runner, &[stays_exiled, reexiled], Zone::Exile);
    assert_zones(&runner, &[untargeted], Zone::Battlefield);
    reexile_via_pull_and_cremate(&mut runner, pull, cremate, reexiled);

    resolve_end_step_return(&mut runner);

    assert_returned_under(&runner, stays_exiled, P0);
    assert_zones(&runner, &[reexiled], Zone::Exile);
    assert_zones(&runner, &[untargeted], Zone::Battlefield);
}

/// CR 608.2c: "any number of target creatures" includes zero; with none, Eerie
/// Interlude must not return the cards an earlier spell exiled.
#[test]
fn eerie_interlude_without_targets_does_not_return_an_earlier_spells_cards() {
    let mut scenario = main_phase();
    let impulse = add_reckless_impulse(&mut scenario);
    let interlude = add_white_instant(&mut scenario, "Eerie Interlude", EERIE_INTERLUDE);
    let untargeted = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();

    let (_, foreign_cards) = publish_foreign_set(&mut runner, impulse);
    runner.cast(interlude).resolve();
    assert_zones(&runner, &[interlude], Zone::Graveyard);
    assert_zones(&runner, &[untargeted], Zone::Battlefield);

    resolve_end_step_return(&mut runner);

    assert_zones(&runner, &foreign_cards, Zone::Exile);
    assert_zones(&runner, &[untargeted], Zone::Battlefield);
}
