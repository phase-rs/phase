//! CR 719.3 + CR 608.2g: a prototype card cast while a spell or ability resolves
//! may be cast as a prototyped spell. Only the elected form is judged against
//! the effect's limits (CR 719.3a), and the resulting permanent keeps that form
//! (CR 719.3b). With both forms legal the player is asked; with one, it is cast.
//!
//! Every card is the printed one, from the integration fixture. Combat Thresher
//! ({7} 3/3, prototype {2}{W} 1/1) draws a card as it enters, so `library` puts
//! spare Islands under the cards a test names. Uldaros Theorix's copies are in
//! `uldaros_theorix.rs`.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::keywords::has_haste;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::{AbilityCost, Effect, ResolutionCastCost, TargetRef};
use engine::types::actions::{AlternativeCastDecision, CastChoice, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    AlternativeCastKeyword, CastOfferKind, CastPaymentMode, CostResume, GameState,
    PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

use AlternativeCastDecision::{Alternative, Normal};

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the integration card fixture is present")
}

// ---------------------------------------------------------------------------
// What a card looks like in each form
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct Look {
    size: (Option<i32>, Option<i32>),
    colors: Vec<ManaColor>,
    mana_value: u32,
    prototyped: bool,
}

fn look(runner: &GameRunner, id: ObjectId) -> Look {
    let object = &runner.state().objects[&id];
    Look {
        size: (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside),
        ),
        colors: object.color.clone(),
        mana_value: object.effective_mana_value(),
        prototyped: object.prototype_form.is_some(),
    }
}

fn thresher_as(form: AlternativeCastDecision) -> Look {
    match form {
        Normal => Look {
            size: (Some(3), Some(3)),
            colors: vec![],
            mana_value: 7,
            prototyped: false,
        },
        Alternative => Look {
            size: (Some(1), Some(1)),
            colors: vec![ManaColor::White],
            mana_value: 3,
            prototyped: true,
        },
    }
}

/// Phyrexian Fleshgorger, {7} 7/5, prototype {1}{B}{B} 3/3.
fn fleshgorger_as(form: AlternativeCastDecision) -> Look {
    match form {
        Normal => Look {
            size: (Some(7), Some(5)),
            colors: vec![],
            mana_value: 7,
            prototyped: false,
        },
        Alternative => Look {
            size: (Some(3), Some(3)),
            colors: vec![ManaColor::Black],
            mana_value: 3,
            prototyped: true,
        },
    }
}

#[track_caller]
fn assert_entered(runner: &GameRunner, id: ObjectId, expected: Look) {
    assert_at_rest(runner);
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.controller, P0);
    assert_eq!(look(runner, id), expected);
}

/// The cast was backed out: the card is in `zone` as printed (CR 719.4), with
/// nothing left to cast it later.
#[track_caller]
fn assert_uncast(runner: &GameRunner, id: ObjectId, zone: Zone, printed: Look) {
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, zone);
    assert_eq!(look(runner, id), printed);
    assert!(
        object.casting_permissions.is_empty(),
        "{:?}",
        object.casting_permissions
    );
}

#[track_caller]
fn assert_at_rest(runner: &GameRunner) {
    let state = runner.state();
    assert!(state.stack.is_empty(), "{:?}", state.stack);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
}

// ---------------------------------------------------------------------------
// Setup and drivers
// ---------------------------------------------------------------------------

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// `names` from the top of `player`'s library, over twelve Islands.
fn library<const N: usize>(
    scenario: &mut GameScenario,
    player: PlayerId,
    names: [&str; N],
) -> [ObjectId; N] {
    let ids = names.map(|name| scenario.add_real_card(player, name, Zone::Library, db()));
    for _ in 0..12 {
        scenario.add_real_card(player, "Island", Zone::Library, db());
    }
    ids
}

fn lands(scenario: &mut GameScenario, color: ManaColor, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_basic_land(P0, color))
        .collect()
}

fn pool(scenario: &mut GameScenario, mana: &[ManaType]) {
    let units = mana
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P0, units);
}

#[track_caller]
fn act(runner: &mut GameRunner, action: GameAction) {
    if let Err(error) = runner.act(action.clone()) {
        panic!(
            "{action:?} was refused: {error:?}; at {:?}",
            runner.state().waiting_for
        );
    }
}

/// Pass priority, order triggers as listed, take the only legal trigger target,
/// and stay out of combat until `done`.
#[track_caller]
fn walk(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..400 {
        if done(runner.state()) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .choose_first_legal_target()
                    .expect("the trigger has a legal target");
            }
            WaitingFor::DeclareAttackers { .. } => act(
                runner,
                GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
            ),
            WaitingFor::DeclareBlockers { .. } => act(
                runner,
                GameAction::DeclareBlockers {
                    assignments: vec![],
                },
            ),
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("never got there; at {:?}", runner.state().waiting_for);
}

/// Resolve the stack until it is empty or a player has something to choose.
#[track_caller]
fn run(runner: &mut GameRunner) {
    walk(runner, |state| match state.waiting_for {
        WaitingFor::Priority { .. } => state.stack.is_empty(),
        WaitingFor::OrderTriggers { .. } | WaitingFor::TriggerTargetSelection { .. } => false,
        _ => true,
    });
}

fn activate(runner: &mut GameRunner, source_id: ObjectId, ability_index: usize) {
    act(
        runner,
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

fn cast_from_hand(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    act(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

/// P0 is asked for the form of `card`, and shown each form's own mana cost.
#[track_caller]
fn assert_form_prompt(runner: &GameRunner, card: ObjectId, prototype_cost: &str) {
    let WaitingFor::AlternativeCastChoice {
        player,
        object_id,
        keyword,
        normal_cost,
        alternative_cost,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("no form prompt: {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, *object_id), (P0, card));
    assert_eq!(*keyword, AlternativeCastKeyword::Prototype);
    assert_eq!(*normal_cost, parse_mtgjson_mana_cost("{7}"));
    assert_eq!(
        *alternative_cost,
        Some(parse_mtgjson_mana_cost(prototype_cost))
    );
}

/// Answer the form prompt of Combat Thresher.
#[track_caller]
fn elect(runner: &mut GameRunner, thresher: ObjectId, choice: AlternativeCastDecision) {
    assert_form_prompt(runner, thresher, "{2}{W}");
    act(runner, GameAction::ChooseAlternativeCast { choice });
}

/// The free-cast window offers exactly `cards`, with `budget` mana value left.
#[track_caller]
fn assert_window(runner: &GameRunner, cards: &[ObjectId], budget: Option<u32>) {
    let WaitingFor::CastOffer {
        kind:
            CastOfferKind::FreeCastWindow {
                candidates,
                remaining_mv_budget,
                ..
            },
        ..
    } = &runner.state().waiting_for
    else {
        panic!("no free-cast window: {:?}", runner.state().waiting_for);
    };
    let names = |ids: &[ObjectId]| -> Vec<String> {
        let mut names: Vec<String> = ids
            .iter()
            .map(|id| runner.state().objects[id].name.clone())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(candidates), names(cards));
    assert_eq!(*remaining_mv_budget, budget);
}

#[track_caller]
fn pick(runner: &mut GameRunner, card: ObjectId) {
    let selection = Some(card);
    act(runner, GameAction::FreeCastWindowChoice { selection });
}

#[track_caller]
fn decline_window(runner: &mut GameRunner) {
    act(runner, GameAction::FreeCastWindowChoice { selection: None });
}

/// Accept the paid cast offered while an ability resolves.
#[track_caller]
fn accept_paid_offer(runner: &mut GameRunner, card: ObjectId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
                ..
            } if hit_card == card
        ),
        "{:?}",
        runner.state().waiting_for
    );
    let choice = CastChoice::Cast;
    act(runner, GameAction::GraveyardPaidCastChoice { choice });
}

/// Accept the "you may" of the resolving ability.
#[track_caller]
fn accept_optional(runner: &mut GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    act(runner, GameAction::DecideOptionalEffect { accept: true });
}

// ---------------------------------------------------------------------------
// Captain Benjamin Sisko: a per-spell limit in a free-cast window
// ---------------------------------------------------------------------------

struct SiskoWindow {
    runner: GameRunner,
    thresher: ObjectId,
    bears: ObjectId,
}

/// P0 controls `officers` Officers, Sisko among them, and has exiled Combat
/// Thresher and Grizzly Bears with his ability.
fn sisko_window(officers: usize) -> SiskoWindow {
    let mut scenario = main_phase();
    let [thresher, bears] = library(&mut scenario, P0, ["Combat Thresher", "Grizzly Bears"]);
    let sisko = scenario.add_real_card(P0, "Captain Benjamin Sisko", Zone::Battlefield, db());
    for _ in 1..officers {
        scenario
            .add_creature(P0, "Officer", 1, 1)
            .with_subtypes(vec!["Officer"]);
    }
    pool(
        &mut scenario,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ],
    );
    let mut runner = scenario.build();
    activate(&mut runner, sisko, 0);
    run(&mut runner);
    SiskoWindow {
        runner,
        thresher,
        bears,
    }
}

/// CR 719.3a: with three to six Officers only the prototyped form (mana value 3)
/// is within the limit, so the card is offered and cast that way without a
/// question. With two, neither form is.
#[test]
fn sisko_casts_the_only_form_within_the_officer_count() {
    let SiskoWindow { runner, bears, .. } = sisko_window(2);
    assert_window(&runner, &[bears], None);

    for officers in [3, 6] {
        let SiskoWindow {
            mut runner,
            thresher,
            bears,
        } = sisko_window(officers);
        assert_window(&runner, &[thresher, bears], None);
        pick(&mut runner, thresher);
        assert_window(&runner, &[bears], None);
        decline_window(&mut runner);
        run(&mut runner);
        assert_entered(&runner, thresher, thresher_as(Alternative));
    }
}

/// CR 719.3: with seven Officers both forms are within the limit, so P0 chooses.
#[test]
fn sisko_asks_for_the_form_when_both_are_legal() {
    for choice in [Normal, Alternative] {
        let SiskoWindow {
            mut runner,
            thresher,
            bears,
        } = sisko_window(7);
        pick(&mut runner, thresher);
        elect(&mut runner, thresher, choice);
        assert_window(&runner, &[bears], None);
        decline_window(&mut runner);
        run(&mut runner);
        assert_entered(&runner, thresher, thresher_as(choice));
    }
}

/// CR 734.1: backing out of the form choice puts the card back in the window as
/// printed, and the window goes on.
#[test]
fn cancelling_the_form_choice_returns_the_card_to_siskos_window() {
    let SiskoWindow {
        mut runner,
        thresher,
        bears,
    } = sisko_window(7);
    pick(&mut runner, thresher);
    assert_form_prompt(&runner, thresher, "{2}{W}");
    act(&mut runner, GameAction::CancelCast);
    assert_window(&runner, &[thresher, bears], None);
    pick(&mut runner, bears);
    assert_window(&runner, &[thresher], None);
    decline_window(&mut runner);
    run(&mut runner);
    assert_at_rest(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_uncast(&runner, thresher, Zone::Exile, thresher_as(Normal));
}

/// A choice made during a resolution can be backed out; the same prompt opened by
/// a cast from hand can't.
#[test]
fn only_a_resolution_form_choice_offers_cancel() {
    let choices = [Normal, Alternative].map(|choice| GameAction::ChooseAlternativeCast { choice });

    let SiskoWindow {
        mut runner,
        thresher,
        ..
    } = sisko_window(7);
    pick(&mut runner, thresher);
    assert_form_prompt(&runner, thresher, "{2}{W}");
    let offered = legal_actions(runner.state());
    assert!(choices.iter().all(|choice| offered.contains(choice)));
    assert!(offered.contains(&GameAction::CancelCast), "{offered:?}");

    let mut scenario = main_phase();
    let fleshgorger = scenario.add_real_card(P0, "Phyrexian Fleshgorger", Zone::Hand, db());
    lands(&mut scenario, ManaColor::Black, 7);
    let mut runner = scenario.build();
    cast_from_hand(&mut runner, fleshgorger);
    assert_form_prompt(&runner, fleshgorger, "{1}{B}{B}");
    let offered = legal_actions(runner.state());
    assert!(choices.iter().all(|choice| offered.contains(choice)));
    assert!(!offered.contains(&GameAction::CancelCast), "{offered:?}");
    assert!(runner.act(GameAction::CancelCast).is_err());
    assert_form_prompt(&runner, fleshgorger, "{1}{B}{B}");
}

// ---------------------------------------------------------------------------
// The Caretaker: one free cast of an opponent's card
// ---------------------------------------------------------------------------

/// P0 faced a dilemma (Abzan Charm) this turn, and at `active`'s end step The
/// Caretaker exiled Combat Thresher from P1's library. P0 has accepted the cast.
fn caretaker_cast(active: PlayerId) -> (GameRunner, ObjectId) {
    caretaker_cast_of(main_phase(), "Combat Thresher", active)
}

/// The same with `card` in P1's library.
fn caretaker_cast_of(
    mut scenario: GameScenario,
    card: &str,
    active: PlayerId,
) -> (GameRunner, ObjectId) {
    library(&mut scenario, P0, []);
    let [_, _, exiled] = library(&mut scenario, P1, ["Island", "Island", card]);
    scenario.add_real_card(P0, "The Caretaker", Zone::Battlefield, db());
    for color in [ManaColor::White, ManaColor::Black, ManaColor::Green] {
        lands(&mut scenario, color, 1);
    }
    let charm = scenario.add_real_card(P0, "Abzan Charm", Zone::Hand, db());
    let mut runner = scenario.build();
    walk(&mut runner, |state| {
        state.active_player == active
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
    });
    runner.cast(charm).modes(&[1]).resolve();
    walk(&mut runner, |state| state.phase == Phase::End);
    assert_eq!(runner.state().active_player, active, "REACH");
    run(&mut runner);
    accept_optional(&mut runner);
    (runner, exiled)
}

/// CR 719.3 + CR 608.2g: P0 chooses the form of P1's card, on either player's
/// turn, and controls the permanent.
#[test]
fn caretaker_asks_its_controller_for_the_form() {
    for active in [P0, P1] {
        for choice in [Normal, Alternative] {
            let (mut runner, thresher) = caretaker_cast(active);
            elect(&mut runner, thresher, choice);
            run(&mut runner);
            assert_entered(&runner, thresher, thresher_as(choice));
            assert_eq!(runner.state().objects[&thresher].owner, P1);
        }
    }
}

/// CR 734.1 + CR 719.4: the cancelled card stays exiled as printed.
#[test]
fn cancelling_caretakers_form_choice_leaves_the_card_exiled_as_printed() {
    let (mut runner, thresher) = caretaker_cast(P0);
    assert_form_prompt(&runner, thresher, "{2}{W}");
    act(&mut runner, GameAction::CancelCast);
    assert_at_rest(&runner);
    assert_uncast(&runner, thresher, Zone::Exile, thresher_as(Normal));
}

const P2: PlayerId = PlayerId(2);

fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    library(&mut scenario, P2, []);
    scenario
}

fn concede(runner: &mut GameRunner, player_id: PlayerId) {
    act(runner, GameAction::Concede { player_id });
}

/// CR 104.3a + CR 800.4a: P1 concedes while P0 chooses the form of P1's card, or
/// the face of P1's modal double-faced card. The card leaves the game, so the
/// choice ends, nothing is cast, and P0 has priority.
#[test]
fn a_form_choice_ends_when_the_cards_owner_leaves() {
    for card in ["Combat Thresher", "Birgi, God of Storytelling"] {
        let (mut runner, exiled) = caretaker_cast_of(three_players(), card, P0);
        match card {
            "Combat Thresher" => assert_form_prompt(&runner, exiled, "{2}{W}"),
            _ => assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::ModalFaceChoice { .. }
                ),
                "REACH: {:?}",
                runner.state().waiting_for
            ),
        }
        let cast = runner.state().spells_cast_this_turn;
        concede(&mut runner, P1);
        assert_at_rest(&runner);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ),
            "{card}: {:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().resolving_stack_entry.is_none(), "{card}");
        assert_eq!(runner.state().spells_cast_this_turn, cast, "{card}");
        assert!(!runner.state().battlefield.contains(&exiled), "{card}");
        // The game goes on to the next player's turn.
        walk(&mut runner, |state| state.active_player == P2);
    }
}

/// The choice stays open when another player leaves. When P0 leaves, it ends with
/// P1's card still exiled.
#[test]
fn a_form_choice_outlasts_only_other_players() {
    let (mut runner, thresher) = caretaker_cast_of(three_players(), "Combat Thresher", P0);
    concede(&mut runner, P2);
    elect(&mut runner, thresher, Alternative);
    run(&mut runner);
    assert_entered(&runner, thresher, thresher_as(Alternative));

    let (mut runner, thresher) = caretaker_cast_of(three_players(), "Combat Thresher", P0);
    assert_form_prompt(&runner, thresher, "{2}{W}");
    concede(&mut runner, P0);
    assert_at_rest(&runner);
    assert_uncast(&runner, thresher, Zone::Exile, thresher_as(Normal));
    walk(&mut runner, |state| state.active_player == P2);
}

/// CR 608.2g + CR 800.4a: Silent-Blade Oni lets P0 cast a card from P1's hand, and
/// P0 concedes halfway: while choosing Combat Thresher's form, or Mind Rot's
/// target. The card stays in P1's hand, and P1 can cast it only in their own main
/// phase, as usual (CR 302.1, CR 307.1).
#[test]
fn a_card_in_hand_keeps_its_ordinary_timing_after_the_chooser_leaves() {
    for name in ["Combat Thresher", "Mind Rot"] {
        let mut scenario = three_players();
        library(&mut scenario, P0, []);
        library(&mut scenario, P1, []);
        let oni = scenario.add_real_card(P0, "Silent-Blade Oni", Zone::Battlefield, db());
        let card = scenario.add_real_card(P1, name, Zone::Hand, db());
        for color in [ManaColor::White, ManaColor::Black] {
            for _ in 0..4 {
                scenario.add_basic_land(P1, color);
            }
        }
        let mut runner = scenario.build();
        let printed = look(&runner, card);
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(oni, AttackTarget::Player(P1))])
            .expect("Silent-Blade Oni attacks");
        walk(&mut runner, |state| {
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. })
        });
        accept_optional(&mut runner);
        act(&mut runner, GameAction::SelectCards { cards: vec![card] });
        match name {
            "Combat Thresher" => assert_form_prompt(&runner, card, "{2}{W}"),
            _ => assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::TargetSelection { player: P0, .. }
                ),
                "REACH: {:?}",
                runner.state().waiting_for
            ),
        }
        assert_eq!(runner.state().objects[&card].casting_permissions.len(), 1);

        concede(&mut runner, P0);
        assert_at_rest(&runner);
        assert_uncast(&runner, card, Zone::Hand, printed);
        assert!(runner.state().pending_cast.is_none(), "{name}");

        let cast = GameAction::CastSpell {
            object_id: card,
            card_id: runner.state().objects[&card].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        };
        let is_offered = |runner: &GameRunner| {
            legal_actions(runner.state()).iter().any(
                |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card),
            )
        };
        let p1_acts_in_main_phase_of = |state: &GameState, active: PlayerId| {
            state.active_player == active
                && state.phase == Phase::PreCombatMain
                && matches!(state.waiting_for, WaitingFor::Priority { player: P1 })
        };
        // The rest of P0's turn, then P2's main phase.
        for wait_for_p2 in [false, true] {
            walk(&mut runner, |state| match wait_for_p2 {
                true => p1_acts_in_main_phase_of(state, P2),
                false => matches!(state.waiting_for, WaitingFor::Priority { player: P1 }),
            });
            assert!(!is_offered(&runner), "{name}");
            // Combat Thresher asks for its form before the timing is checked.
            let mut attempt = runner.state().clone();
            let mut result = apply(&mut attempt, P1, cast.clone());
            if matches!(
                attempt.waiting_for,
                WaitingFor::AlternativeCastChoice { .. }
            ) {
                let choice = Alternative;
                result = apply(
                    &mut attempt,
                    P1,
                    GameAction::ChooseAlternativeCast { choice },
                );
            }
            assert!(result.is_err(), "{name}");
        }
        walk(&mut runner, |state| p1_acts_in_main_phase_of(state, P1));
        assert!(is_offered(&runner), "{name}");
        act(&mut runner, cast);
        if name == "Combat Thresher" {
            let choice = Alternative;
            act(&mut runner, GameAction::ChooseAlternativeCast { choice });
            run(&mut runner);
            assert_at_rest(&runner);
            let object = &runner.state().objects[&card];
            assert_eq!((object.zone, object.controller), (Zone::Battlefield, P1));
            assert_eq!(look(&runner, card), thresher_as(Alternative));
        }
    }
}

/// Tinybones, the Pickpocket has dealt P1 combat damage in a three-player game. P0
/// casts Combat Thresher from P1's graveyard as `choice` and has yet to pay for it.
fn tinybones_payment(choice: AlternativeCastDecision) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    library(&mut scenario, P0, []);
    library(&mut scenario, P1, []);
    let tinybones =
        scenario.add_real_card(P0, "Tinybones, the Pickpocket", Zone::Battlefield, db());
    lands(&mut scenario, ManaColor::White, 8);
    let thresher = scenario.add_real_card(P1, "Combat Thresher", Zone::Graveyard, db());
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(tinybones, AttackTarget::Player(P1))])
        .expect("Tinybones attacks");
    walk(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. })
    });
    accept_optional(&mut runner);
    accept_paid_offer(&mut runner, thresher);
    elect(&mut runner, thresher, choice);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "REACH: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(look(&runner, thresher), thresher_as(choice), "REACH");
    (runner, thresher)
}

/// CR 800.4a + CR 719.4: P0 concedes at the payment. The card is in P1's graveyard
/// as printed, and nothing of the cast is left.
#[test]
fn a_card_regains_its_printed_look_when_the_payer_leaves() {
    for choice in [Normal, Alternative] {
        let (mut runner, thresher) = tinybones_payment(choice);
        concede(&mut runner, P0);
        assert_at_rest(&runner);
        assert_uncast(&runner, thresher, Zone::Graveyard, thresher_as(Normal));
        assert!(runner.state().pending_cast.is_none());
        assert!(runner.state().objects[&thresher]
            .spell_announcement
            .is_none());
        walk(&mut runner, |state| state.active_player == P2);
    }
}

/// CR 800.4a: P1 concedes at P0's payment instead. The card leaves with its owner,
/// so the cast ends, and P0's turn goes on.
#[test]
fn a_cast_ends_at_the_payment_when_the_cards_owner_leaves() {
    for choice in [Normal, Alternative] {
        let (mut runner, thresher) = tinybones_payment(choice);
        concede(&mut runner, P1);
        assert_at_rest(&runner);
        assert!(runner.state().pending_cast.is_none());
        assert!(runner.state().resolving_stack_entry.is_none());
        assert_eq!(runner.state().active_player, P0);
        assert!(!runner.state().battlefield.contains(&thresher));
        walk(&mut runner, |state| state.active_player == P2);
    }
}

/// CR 608.2c + CR 800.4a: Etali, Primal Conqueror offers the first nonland card of
/// every library. P1 leaves while the offer is open, or while P0 chooses the form or
/// the targets of P1's card. P0 can still cast P2's card, and P1's is not listed.
#[test]
fn the_other_offered_cards_remain_when_one_owner_leaves() {
    for (theirs, picked) in [
        ("Combat Thresher", true),
        ("Mind Rot", true),
        ("Mind Rot", false),
    ] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let [own] = library(&mut scenario, P0, ["Grizzly Bears"]);
        let [theirs_id] = library(&mut scenario, P1, [theirs]);
        let [elves] = library(&mut scenario, P2, ["Llanowar Elves"]);
        let etali = scenario.add_real_card(P0, "Etali, Primal Conqueror", Zone::Hand, db());
        lands(&mut scenario, ManaColor::Red, 7);
        let mut runner = scenario.build();
        cast_from_hand(&mut runner, etali);
        run(&mut runner);
        assert_window(&runner, &[own, theirs_id, elves], None);
        if picked {
            pick(&mut runner, theirs_id);
            assert_announcing(&runner, P0, theirs_id);
        }
        concede(&mut runner, P1);
        assert_window(&runner, &[own, elves], None);
        pick(&mut runner, elves);
        assert_window(&runner, &[own], None);
        decline_window(&mut runner);
        run(&mut runner);
        assert_at_rest(&runner);
        assert_eq!(runner.state().objects[&elves].zone, Zone::Battlefield);
        assert!(!runner.state().battlefield.contains(&theirs_id));
    }
}

/// An open offer that loses its last card ends, and the game goes on.
#[test]
fn an_open_offer_ends_when_its_last_cards_leave() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let [bears] = library(&mut scenario, P1, ["Grizzly Bears"]);
    library(&mut scenario, P2, []);
    let wealth = wealth_in_hand(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(wealth).x(7).target_player(P1).commit();
    run(&mut runner);
    assert_window(&runner, &[bears], None);
    concede(&mut runner, P1);
    assert_at_rest(&runner);
    assert!(runner.state().resolving_stack_entry.is_none());
    assert_eq!(runner.state().objects[&wealth].zone, Zone::Graveyard);
    walk(&mut runner, |state| state.active_player == P2);
}

/// `player` is choosing the form, the targets or the payment of `card`.
#[track_caller]
fn assert_announcing(runner: &GameRunner, player: PlayerId, card: ObjectId) {
    let waiting_for = &runner.state().waiting_for;
    let announcing = match waiting_for {
        WaitingFor::AlternativeCastChoice { object_id, .. } => *object_id == card,
        WaitingFor::TargetSelection { pending_cast, .. }
        | WaitingFor::PayCost {
            resume:
                CostResume::SpellCost {
                    spell: pending_cast,
                    ..
                },
            ..
        } => pending_cast.object_id == card,
        _ => false,
    };
    assert!(
        announcing && waiting_for.acting_player() == Some(player),
        "REACH: {waiting_for:?}"
    );
}

/// Villainous Wealth in P0's hand, and the mana to cast it with X = 7.
fn wealth_in_hand(scenario: &mut GameScenario) -> ObjectId {
    let mut mana = vec![ManaType::Colorless; 7];
    mana.extend([ManaType::Black, ManaType::Green, ManaType::Blue]);
    pool(scenario, &mana);
    scenario.add_real_card(P0, "Villainous Wealth", Zone::Hand, db())
}

/// Commandeer in P1's hand, and the mana to cast it.
fn commandeer_in_hand(scenario: &mut GameScenario) -> ObjectId {
    let blue = ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P1, vec![blue; 7]);
    scenario.add_real_card(P1, "Commandeer", Zone::Hand, db())
}

/// P0 has cast `spell`. P1 gains control of it with `commandeer`, keeps its targets,
/// and it resolves until P1 is asked something.
#[track_caller]
fn resolve_under_p1(runner: &mut GameRunner, spell: ObjectId, commandeer: ObjectId) {
    act(runner, GameAction::PassPriority);
    runner.cast(commandeer).target_object(spell).commit();
    walk(runner, |state| {
        !matches!(state.waiting_for, WaitingFor::Priority { .. })
            || !state.stack.iter().any(|entry| entry.id == commandeer)
    });
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        act(runner, GameAction::DecideOptionalEffect { accept: false });
    }
    run(runner);
    assert_eq!(runner.state().objects[&spell].controller, P1);
    assert_eq!(runner.state().waiting_for.acting_player(), Some(P1));
}

/// Villainous Wealth under P1's control offers P1 the cards `names` of P2's library.
/// P0 and P1 each have two Llanowar Elves, for Bone Splinters.
fn stolen_wealth<const N: usize>(names: [&str; N]) -> (GameRunner, ObjectId, [ObjectId; N]) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    library(&mut scenario, P0, []);
    let cards = library(&mut scenario, P2, names);
    for player in [P0, P0, P1, P1] {
        scenario.add_real_card(player, "Llanowar Elves", Zone::Battlefield, db());
    }
    let wealth = wealth_in_hand(&mut scenario);
    let commandeer = commandeer_in_hand(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(wealth).x(7).target_player(P2).commit();
    resolve_under_p1(&mut runner, wealth, commandeer);
    assert_offered_to(&runner, P1, &cards, None);
    (runner, wealth, cards)
}

/// `player` holds a free-cast window over exactly `cards`.
#[track_caller]
fn assert_offered_to(
    runner: &GameRunner,
    player: PlayerId,
    cards: &[ObjectId],
    budget: Option<u32>,
) {
    assert_window(runner, cards, budget);
    assert_eq!(runner.state().waiting_for.acting_player(), Some(player));
}

/// How often `spell` is reported resolved while `action` is carried out.
#[track_caller]
fn times_resolved(runner: &mut GameRunner, action: GameAction, spell: ObjectId) -> usize {
    let result = runner.act(action).expect("the action is accepted");
    result
        .events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell),
        )
        .count()
}

/// CR 800.4a + CR 109.5 + CR 608.2g: P1 took P0's Villainous Wealth with Commandeer
/// and leaves while the offer is open, or while choosing the form, the targets or the
/// payment (Bone Splinters' sacrifice) of a card. Nothing of P1's cast is left on that
/// card. The spell is P0's again, so P0 may cast both cards before it finishes.
#[test]
fn a_stolen_spells_casts_pass_to_its_caster_when_the_thief_leaves() {
    for (first, picked) in [
        ("Combat Thresher", true),
        ("Mind Rot", true),
        ("Bone Splinters", true),
        ("Combat Thresher", false),
    ] {
        let (mut runner, wealth, [card, bears]) = stolen_wealth([first, "Grizzly Bears"]);
        let printed = look(&runner, card);
        if picked {
            pick(&mut runner, card);
            assert_announcing(&runner, P1, card);
        }
        if first == "Bone Splinters" {
            runner
                .choose_first_legal_target()
                .expect("a creature to destroy");
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }),
                "REACH: {:?}",
                runner.state().waiting_for
            );
            assert_announcing(&runner, P1, card);
        }

        let concession = GameAction::Concede { player_id: P1 };
        assert_eq!(times_resolved(&mut runner, concession, wealth), 0);
        assert_uncast(&runner, card, Zone::Exile, printed);
        assert_eq!(runner.state().objects[&wealth].controller, P0);
        assert_offered_to(&runner, P0, &[card, bears], None);

        let mut runner = reload(&runner);
        pick(&mut runner, bears);
        assert_offered_to(&runner, P0, &[card], None);
        if first == "Combat Thresher" {
            pick(&mut runner, card);
            elect(&mut runner, card, Alternative);
            run(&mut runner);
            assert_entered(&runner, card, thresher_as(Alternative));
        } else {
            let decline = GameAction::FreeCastWindowChoice { selection: None };
            assert_eq!(times_resolved(&mut runner, decline, wealth), 1);
            run(&mut runner);
            assert_at_rest(&runner);
        }
        assert!(runner.state().resolving_stack_entry.is_none());
        let spell = &runner.state().objects[&wealth];
        assert_eq!((spell.zone, spell.controller), (Zone::Graveyard, P0));
        let bears = &runner.state().objects[&bears];
        assert_eq!((bears.zone, bears.controller), (Zone::Battlefield, P0));
        walk(&mut runner, |state| state.active_player == P2);
    }
}

/// Knowledge Exploitation under P1's control, asking P1 whether to cast the Mind Rot
/// it found in P2's library.
fn stolen_exploitation() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let [mind_rot] = library(&mut scenario, P2, ["Mind Rot"]);
    pool(&mut scenario, &[ManaType::Blue; 7]);
    let exploitation = scenario.add_real_card(P0, "Knowledge Exploitation", Zone::Hand, db());
    let commandeer = commandeer_in_hand(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(exploitation).target_player(P2).commit();
    resolve_under_p1(&mut runner, exploitation, commandeer);
    let cards = vec![mind_rot];
    act(&mut runner, GameAction::SelectCards { cards });
    assert_may_cast(&runner, P1);
    (runner, exploitation, mind_rot)
}

/// `player` is asked whether to cast what the resolving spell offers.
#[track_caller]
fn assert_may_cast(runner: &GameRunner, asked: PlayerId) {
    let waiting_for = &runner.state().waiting_for;
    assert!(
        matches!(waiting_for, WaitingFor::OptionalEffectChoice { player, .. } if *player == asked),
        "REACH: {waiting_for:?}"
    );
}

/// Which of P0 and P2 see the face of `card`, which is in P2's library.
fn seen_by(runner: &GameRunner, card: ObjectId) -> [bool; 2] {
    let name = &runner.state().objects[&card].name;
    [P0, P2].map(|viewer| {
        let view = filter_state_for_viewer(runner.state(), viewer);
        view.objects
            .get(&card)
            .is_some_and(|card| card.name == *name)
    })
}

/// CR 109.5 + CR 608.2d: P1, who had taken Knowledge Exploitation, leaves while asked
/// whether to cast the card it found. P0 is asked instead, and sees the card until it
/// is shuffled away.
#[test]
fn a_stolen_spells_may_passes_to_its_caster_when_the_thief_leaves() {
    let (mut runner, exploitation, mind_rot) = stolen_exploitation();
    let concession = GameAction::Concede { player_id: P1 };
    assert_eq!(times_resolved(&mut runner, concession, exploitation), 0);
    assert_may_cast(&runner, P0);
    assert_eq!(seen_by(&runner, mind_rot), [true, false]);

    let mut declined = reload(&runner);
    let decline = GameAction::DecideOptionalEffect { accept: false };
    assert_eq!(times_resolved(&mut declined, decline, exploitation), 1);
    assert_at_rest(&declined);
    assert_eq!(seen_by(&declined, mind_rot), [false, false]);

    accept_optional(&mut runner);
    assert_announcing(&runner, P0, mind_rot);
}

/// CR 109.5 + CR 608.2g: Knowledge Exploitation finds one card in P2's library. P1, who
/// had taken it, leaves while choosing that card's targets. P0 sees the card and may
/// cast it or not; then P2 shuffles and the spell finishes.
#[test]
fn a_stolen_spells_one_card_passes_to_its_caster_when_the_thief_leaves() {
    let (mut runner, exploitation, mind_rot) = stolen_exploitation();
    let accept = GameAction::DecideOptionalEffect { accept: true };
    act(&mut runner, accept);
    assert_announcing(&runner, P1, mind_rot);
    let concession = GameAction::Concede { player_id: P1 };
    assert_eq!(times_resolved(&mut runner, concession, exploitation), 0);
    assert_offered_to(&runner, P0, &[mind_rot], None);
    assert_eq!(seen_by(&runner, mind_rot), [true, false]);
    pick(&mut runner, mind_rot);
    assert_announcing(&runner, P0, mind_rot);
    assert_eq!(seen_by(&runner, mind_rot), [true, false]);
    act(&mut runner, GameAction::CancelCast);
    assert_offered_to(&runner, P0, &[mind_rot], None);
    assert_eq!(seen_by(&runner, mind_rot), [true, false]);

    let mut declined = reload(&runner);
    let decline = GameAction::FreeCastWindowChoice { selection: None };
    assert_eq!(times_resolved(&mut declined, decline, exploitation), 1);
    assert_at_rest(&declined);
    assert_eq!(seen_by(&declined, mind_rot), [false, false]);
    assert_uncast(
        &declined,
        mind_rot,
        Zone::Library,
        look(&declined, mind_rot),
    );

    pick(&mut runner, mind_rot);
    runner
        .choose_first_legal_target()
        .expect("a player to discard");
    for runner in [&declined, &runner] {
        let spell = &runner.state().objects[&exploitation];
        assert_eq!((spell.zone, spell.controller), (Zone::Graveyard, P0));
        assert!(runner.state().resolving_stack_entry.is_none());
    }
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.id == mind_rot && entry.controller == P0));
    run(&mut runner);
    assert_at_rest(&runner);
}

/// How far a spell that asks for a card before casting it has come.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PickStep {
    May,
    Pick,
    Targets,
}

/// `chooser` is asked to pick one of exactly `expected` to cast.
#[track_caller]
fn assert_picks_from(runner: &GameRunner, chooser: PlayerId, expected: &[ObjectId]) {
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("no pick: {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, cards.as_slice()), (chooser, expected));
}

/// CR 109.5 + CR 608.2d + CR 608.2g: Baral's Expertise ("from your hand") and Sorcerous
/// Squall ("from that player's graveyard") ask whether to cast, then which card, then
/// its targets. P1, who had taken the spell, leaves at each step. P0 then chooses among
/// every card P0 could cast: from P0's own hand, or the same graveyard, whose spell is
/// still exiled afterwards.
#[test]
fn a_stolen_spells_pick_passes_to_its_caster_when_the_thief_leaves() {
    for name in ["Baral's Expertise", "Sorcerous Squall"] {
        for left_at in [PickStep::May, PickStep::Pick, PickStep::Targets] {
            let mut scenario = GameScenario::new_n_player(3, 42);
            scenario.at_phase(Phase::PreCombatMain);
            library(&mut scenario, P0, []);
            let milled = library(&mut scenario, P2, ["Mind Rot", "Divination"]);
            let in_hand = ["Mind Rot", "Divination"]
                .map(|card| scenario.add_real_card(P0, card, Zone::Hand, db()));
            scenario.add_real_card(P0, "Serra Angel", Zone::Hand, db());
            let thiefs = scenario.add_real_card(P1, "Mind Rot", Zone::Hand, db());
            pool(&mut scenario, &[ManaType::Blue; 9]);
            let spell = scenario.add_real_card(P0, name, Zone::Hand, db());
            let commandeer = commandeer_in_hand(&mut scenario);
            let mut runner = scenario.build();
            let (offered, p1_casts, zone, used) = if name == "Baral's Expertise" {
                runner.cast(spell).commit();
                (in_hand, thiefs, Zone::Hand, Zone::Graveyard)
            } else {
                runner.cast(spell).target_player(P2).commit();
                (milled, milled[0], Zone::Graveyard, Zone::Exile)
            };
            resolve_under_p1(&mut runner, spell, commandeer);
            assert_may_cast(&runner, P1);
            if left_at != PickStep::May {
                let accept = GameAction::DecideOptionalEffect { accept: true };
                act(&mut runner, accept);
                assert!(
                    matches!(&runner.state().waiting_for,
                        WaitingFor::EffectZoneChoice { player: P1, cards, .. } if cards.contains(&p1_casts)),
                    "REACH: {:?}",
                    runner.state().waiting_for
                );
            }
            if left_at == PickStep::Targets {
                let cards = vec![p1_casts];
                act(&mut runner, GameAction::SelectCards { cards });
                assert_announcing(&runner, P1, p1_casts);
            }

            let concession = GameAction::Concede { player_id: P1 };
            assert_eq!(times_resolved(&mut runner, concession, spell), 0);
            let mut runner = reload(&runner);
            let [mind_rot, divination] = offered;
            if left_at == PickStep::May {
                accept_optional(&mut runner);
            }
            let cast = if left_at == PickStep::Targets {
                assert_offered_to(&runner, P0, &offered, None);
                GameAction::FreeCastWindowChoice {
                    selection: Some(divination),
                }
            } else {
                assert_picks_from(&runner, P0, &offered);
                let cards = vec![divination];
                GameAction::SelectCards { cards }
            };
            assert_eq!(times_resolved(&mut runner, cast, spell), 1);
            run(&mut runner);
            assert_at_rest(&runner);
            let zones = [mind_rot, divination, spell].map(|id| runner.state().objects[&id].zone);
            assert_eq!(zones, [zone, used, Zone::Graveyard], "{name} {left_at:?}");
            assert_eq!(runner.state().objects[&spell].controller, P0);
        }
    }
}

/// CR 800.4a + CR 608.2d: P2 leaves while P0 picks a card from P2's graveyard to cast.
/// Nothing is left to pick, so Sorcerous Squall finishes.
#[test]
fn a_pick_ends_when_its_cards_leave() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    library(&mut scenario, P0, []);
    let cards = library(&mut scenario, P2, ["Mind Rot", "Divination"]);
    pool(&mut scenario, &[ManaType::Blue; 9]);
    let squall = scenario.add_real_card(P0, "Sorcerous Squall", Zone::Hand, db());
    let mut runner = scenario.build();
    runner.cast(squall).target_player(P2).commit();
    run(&mut runner);
    accept_optional(&mut runner);
    assert_picks_from(&runner, P0, &cards);
    let concession = GameAction::Concede { player_id: P2 };
    assert_eq!(times_resolved(&mut runner, concession, squall), 1);
    assert_at_rest(&runner);
    assert!(runner.state().resolving_stack_entry.is_none());
}

/// CR 800.4a + CR 400.7: a spell P1 had already cast this way is exiled when P1
/// leaves. It is a new object there, not one of the cards Villainous Wealth exiled,
/// so P0 is offered only the other one.
#[test]
fn a_card_the_thief_already_cast_is_not_offered_again() {
    let (mut runner, _, [thresher, bears]) = stolen_wealth(["Combat Thresher", "Grizzly Bears"]);
    pick(&mut runner, bears);
    pick(&mut runner, thresher);
    assert_announcing(&runner, P1, thresher);
    concede(&mut runner, P1);
    assert_offered_to(&runner, P0, &[thresher], None);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
}

/// CR 109.5 + CR 202.3: "your graveyard and/or hand" of Invoke Calamity is P0's once
/// P1, who had taken it, leaves. P1 cast one spell of mana value 1, so P0 has one
/// cast and a total of 5 left, and the spell then exiles itself.
#[test]
fn a_window_over_your_own_cards_reads_the_casters() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        library(&mut scenario, player, []);
    }
    let invoke = scenario.add_real_card(P0, "Invoke Calamity", Zone::Hand, db());
    let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db());
    let strike = scenario.add_real_card(P0, "Lightning Strike", Zone::Hand, db());
    let opt = scenario.add_real_card(P1, "Opt", Zone::Hand, db());
    let mind_rot = scenario.add_real_card(P1, "Mind Rot", Zone::Hand, db());
    pool(&mut scenario, &[ManaType::Red; 5]);
    let commandeer = commandeer_in_hand(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(invoke).commit();
    resolve_under_p1(&mut runner, invoke, commandeer);
    assert_offered_to(&runner, P1, &[opt, mind_rot], Some(6));
    pick(&mut runner, opt);
    assert_offered_to(&runner, P1, &[mind_rot], Some(5));
    pick(&mut runner, mind_rot);
    assert_announcing(&runner, P1, mind_rot);

    concede(&mut runner, P1);
    assert_offered_to(&runner, P0, &[divination, strike], Some(5));
    let pick = GameAction::FreeCastWindowChoice {
        selection: Some(divination),
    };
    assert_eq!(times_resolved(&mut runner, pick, invoke), 1);
    assert_eq!(runner.state().objects[&invoke].zone, Zone::Exile);
    let hand = runner.state().players[0].hand.len();
    run(&mut runner);
    assert_at_rest(&runner);
    assert_eq!(runner.state().players[0].hand.len(), hand + 2);
    // "If those spells would be put into your graveyard, exile them instead."
    assert_eq!(runner.state().objects[&divination].zone, Zone::Exile);
}

/// Only P0 may answer or cancel, also for a card that P1 owns.
#[test]
fn the_other_player_cannot_answer_the_form_choice() {
    let (mut runner, thresher) = caretaker_cast(P0);
    for action in [
        GameAction::ChooseAlternativeCast { choice: Normal },
        GameAction::ChooseAlternativeCast {
            choice: Alternative,
        },
        GameAction::CancelCast,
    ] {
        assert!(
            apply(runner.state_mut(), P1, action.clone()).is_err(),
            "{action:?}"
        );
        assert_form_prompt(&runner, thresher, "{2}{W}");
    }
    apply(
        runner.state_mut(),
        P0,
        GameAction::ChooseAlternativeCast {
            choice: Alternative,
        },
    )
    .expect("P0 answers");
    run(&mut runner);
    assert_entered(&runner, thresher, thresher_as(Alternative));
}

/// Save the game and load it again.
fn reload(runner: &GameRunner) -> GameRunner {
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the game is saved");
    GameRunner::from_state(
        serde_json::from_str::<PersistedGameState>(&saved)
            .expect("the save is read")
            .prepare_for_restore(PersistedRestoreFinalization::Immediate)
            .expect("the save is coherent")
            .finalize_immediately()
            .expect("the game is restored"),
    )
}

/// A game saved at the form choice loads there, and the choice still works: in
/// The Caretaker's ability and in Sisko's window.
#[test]
fn a_game_saved_at_the_form_choice_can_be_resumed() {
    let (runner, thresher) = caretaker_cast(P0);
    assert_form_prompt(&runner, thresher, "{2}{W}");
    let mut loaded = reload(&runner);
    elect(&mut loaded, thresher, Alternative);
    run(&mut loaded);
    assert_entered(&loaded, thresher, thresher_as(Alternative));

    let SiskoWindow {
        mut runner,
        thresher,
        bears,
    } = sisko_window(7);
    pick(&mut runner, thresher);
    assert_form_prompt(&runner, thresher, "{2}{W}");
    let mut loaded = reload(&runner);
    elect(&mut loaded, thresher, Alternative);
    assert_window(&loaded, &[bears], None);
    decline_window(&mut loaded);
    run(&mut loaded);
    assert_entered(&loaded, thresher, thresher_as(Alternative));
}

// ---------------------------------------------------------------------------
// Who sees the choice
// ---------------------------------------------------------------------------

/// What P0, P1 and a spectator are shown.
fn views(runner: &GameRunner) -> [GameState; 3] {
    let state = runner.state();
    [
        filter_state_for_viewer(state, P0),
        filter_state_for_viewer(state, P1),
        filter_state_for_unseated_viewer(state),
    ]
}

/// Combat Thresher's name and the mana cost of each form, as they are sent.
fn thresher_facts() -> [String; 3] {
    let cost = |cost| serde_json::to_string(&parse_mtgjson_mana_cost(cost)).unwrap();
    ["Combat Thresher".to_owned(), cost("{7}"), cost("{2}{W}")]
}

#[track_caller]
fn assert_shows_nothing_of_thresher(view: &GameState) {
    let sent = serde_json::to_string(view).unwrap();
    for fact in thresher_facts() {
        assert!(!sent.contains(&fact), "{fact}");
    }
}

/// CR 406.3 + CR 400.2: Mosswort Bridge's card is face down, and cancelling
/// leaves it so. Only P0, who may look at it, is shown the choice.
#[test]
fn the_form_choice_of_a_hidden_card_is_shown_only_to_its_caster() {
    let mut scenario = main_phase();
    let [thresher, ..] = library(
        &mut scenario,
        P0,
        ["Combat Thresher", "Island", "Island", "Island"],
    );
    scenario.add_creature(P0, "Power Ten", 10, 10);
    let bridge = scenario.add_real_card(P0, "Mosswort Bridge", Zone::Hand, db());
    pool(&mut scenario, &[ManaType::Green]);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&bridge].card_id;
    act(
        &mut runner,
        GameAction::PlayLand {
            object_id: bridge,
            card_id,
        },
    );
    walk(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::DigChoice { .. })
    });
    let cards = vec![thresher];
    act(&mut runner, GameAction::SelectCards { cards });
    run(&mut runner);
    assert_at_rest(&runner);
    // It entered tapped. Untap it here rather than play to the next turn.
    let land = runner.state_mut().objects.get_mut(&bridge).unwrap();
    land.tapped = false;
    activate(&mut runner, bridge, 1);
    run(&mut runner);
    accept_optional(&mut runner);

    assert_form_prompt(&runner, thresher, "{2}{W}");
    assert_eq!(runner.state().objects[&thresher].zone, Zone::Exile);
    assert!(runner.state().objects[&thresher].face_down, "REACH");
    let [caster, others @ ..] = views(&runner);
    assert_eq!(caster.waiting_for, runner.state().waiting_for);
    let sent = serde_json::to_string(&caster).unwrap();
    for fact in thresher_facts() {
        assert!(sent.contains(&fact), "REACH: {fact}");
    }
    for other in &others {
        assert_eq!(other.waiting_for, WaitingFor::Priority { player: P0 });
        assert_shows_nothing_of_thresher(other);
    }

    act(&mut runner, GameAction::CancelCast);
    assert_at_rest(&runner);
    assert_eq!(runner.state().objects[&thresher].zone, Zone::Exile);
    assert!(runner.state().objects[&thresher].face_down);
    let [_, others @ ..] = views(&runner);
    for other in &others {
        assert_shows_nothing_of_thresher(other);
    }
}

/// CR 406.3: The Caretaker's card is exiled face up, so everyone sees the choice.
#[test]
fn the_form_choice_of_a_face_up_card_is_shown_to_everyone() {
    let (runner, thresher) = caretaker_cast(P0);
    assert_form_prompt(&runner, thresher, "{2}{W}");
    for view in views(&runner) {
        assert_eq!(view.waiting_for, runner.state().waiting_for);
        assert_eq!(view.objects[&thresher].name, "Combat Thresher");
    }
}

/// CR 719.3b: a prototyped permanent keeps its form when an activation of one of
/// its abilities is cancelled. Viridian Longbow grants the ability.
#[test]
fn cancelling_an_activation_keeps_the_prototyped_permanent() {
    let mut scenario = main_phase();
    library(&mut scenario, P0, []);
    let thresher = scenario.add_real_card(P0, "Combat Thresher", Zone::Hand, db());
    let longbow = scenario.add_real_card(P0, "Viridian Longbow", Zone::Battlefield, db());
    // {7} for the normal form to be payable too, then {3} to equip.
    pool(&mut scenario, &[ManaType::White; 10]);
    let mut runner = scenario.build();
    runner
        .cast(thresher)
        .alternative_cast(Alternative)
        .resolve();
    assert_entered(&runner, thresher, thresher_as(Alternative));
    runner
        .activate(longbow, 0)
        .target_object(thresher)
        .resolve();
    // Without summoning sickness (CR 302.6) its {T} ability can be activated.
    runner
        .state_mut()
        .objects
        .get_mut(&thresher)
        .unwrap()
        .summoning_sick = false;
    let ping = runner.state().objects[&thresher]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::DealDamage { .. }))
        .expect("REACH: the Longbow grants its ability");

    activate(&mut runner, thresher, ping);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "REACH: {:?}",
        runner.state().waiting_for
    );
    act(&mut runner, GameAction::CancelCast);
    assert_entered(&runner, thresher, thresher_as(Alternative));
}

// ---------------------------------------------------------------------------
// Primeval Spawn: a total shared by the spells cast
// ---------------------------------------------------------------------------

/// Murder destroys Primeval Spawn, whose ability exiles `names` and Islands and
/// lets P0 cast spells with total mana value 10 or less.
fn primeval_spawn_window<const N: usize>(names: [&str; N]) -> (GameRunner, [ObjectId; N]) {
    let mut scenario = main_phase();
    let cards = library(&mut scenario, P0, names);
    let spawn = scenario.add_real_card(P0, "Primeval Spawn", Zone::Battlefield, db());
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
    lands(&mut scenario, ManaColor::Black, 3);
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&spawn].zone,
        Zone::Battlefield,
        "REACH"
    );
    runner.cast(murder).target_object(spawn).commit();
    run(&mut runner);
    (runner, cards)
}

/// CR 202.3 + CR 719.3a: the total counts the form that was cast. After a normal
/// Thresher 3 is left, which fits only a prototyped Fleshgorger; after a
/// prototyped one 7 is left, which fits both of its forms.
#[test]
fn primeval_spawn_total_counts_the_form_that_was_cast() {
    for (choice, left) in [(Normal, 3), (Alternative, 7)] {
        let (mut runner, [thresher, fleshgorger]) =
            primeval_spawn_window(["Combat Thresher", "Phyrexian Fleshgorger"]);
        assert_window(&runner, &[thresher, fleshgorger], Some(10));
        pick(&mut runner, thresher);
        elect(&mut runner, thresher, choice);
        assert_window(&runner, &[fleshgorger], Some(left));
        pick(&mut runner, fleshgorger);
        let expected = if left == 7 {
            assert_form_prompt(&runner, fleshgorger, "{1}{B}{B}");
            act(
                &mut runner,
                GameAction::ChooseAlternativeCast { choice: Normal },
            );
            Normal
        } else {
            Alternative
        };
        run(&mut runner);
        assert_entered(&runner, thresher, thresher_as(choice));
        assert_entered(&runner, fleshgorger, fleshgorger_as(expected));
    }
}

/// CR 709.3a: a split card counts the half being cast (2 for either half of
/// Fire // Ice), not both halves (4). With 3 left, Ice can be cast and leaves 1.
#[test]
fn primeval_spawn_total_counts_one_half_of_a_split_card() {
    let (mut runner, [thresher, fire, bears, elves]) =
        primeval_spawn_window(["Combat Thresher", "Fire", "Grizzly Bears", "Llanowar Elves"]);
    assert_eq!(
        look(&runner, fire).mana_value,
        4,
        "REACH: the card has both halves"
    );
    assert_window(&runner, &[thresher, fire, bears, elves], Some(10));
    pick(&mut runner, thresher);
    elect(&mut runner, thresher, Normal);
    assert_window(&runner, &[fire, bears, elves], Some(3));
    pick(&mut runner, fire);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ModalFaceChoice { object_id, .. } if object_id == fire),
        "{:?}",
        runner.state().waiting_for
    );
    act(&mut runner, GameAction::ChooseModalFace { back_face: true });
    let land = runner.state().battlefield[0];
    act(
        &mut runner,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Object(land)],
        },
    );
    let ice = &runner.state().objects[&fire];
    assert_eq!((ice.zone, ice.name.as_str()), (Zone::Stack, "Ice"));
    assert_eq!(look(&runner, fire).mana_value, 2);
    // Grizzly Bears (2) no longer fits.
    assert_window(&runner, &[elves], Some(1));
}

/// CR 202.3: a listed card that no longer fits the total when it is picked is
/// not cast, and the window opens again without it. No game action lowers the
/// total under an open window, so the test does.
#[test]
fn a_pick_over_the_total_reopens_the_window_without_the_card() {
    let (mut runner, [thresher, bears]) =
        primeval_spawn_window(["Combat Thresher", "Grizzly Bears"]);
    assert_window(&runner, &[thresher, bears], Some(10));
    let WaitingFor::CastOffer {
        kind:
            CastOfferKind::FreeCastWindow {
                remaining_mv_budget,
                ..
            },
        ..
    } = &mut runner.state_mut().waiting_for
    else {
        unreachable!("asserted above");
    };
    *remaining_mv_budget = Some(2);
    pick(&mut runner, thresher);
    assert_window(&runner, &[bears], Some(2));
    assert_uncast(&runner, thresher, Zone::Exile, thresher_as(Normal));
}

// ---------------------------------------------------------------------------
// Cascade and a free cast from hand
// ---------------------------------------------------------------------------

/// Maelstrom Wanderer's first cascade has found Combat Thresher and P0 has
/// chosen to cast it. The second will find Grizzly Bears.
fn wanderer_cascade() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    let [_, thresher, _, bears] = library(
        &mut scenario,
        P0,
        ["Island", "Combat Thresher", "Island", "Grizzly Bears"],
    );
    let wanderer = scenario.add_real_card(P0, "Maelstrom Wanderer", Zone::Hand, db());
    let mut mana = vec![ManaType::Colorless; 5];
    mana.extend([ManaType::Green, ManaType::Blue, ManaType::Red]);
    pool(&mut scenario, &mana);
    let mut runner = scenario.build();
    cast_from_hand(&mut runner, wanderer);
    answer_cascade(&mut runner, thresher, CastChoice::Cast);
    (runner, thresher, bears)
}

#[track_caller]
fn answer_cascade(runner: &mut GameRunner, hit: ObjectId, choice: CastChoice) {
    run(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::Cascade { hit_card, .. },
                ..
            } if hit_card == hit
        ),
        "{:?}",
        runner.state().waiting_for
    );
    act(runner, GameAction::CascadeChoice { choice });
}

#[test]
fn cascade_asks_for_the_form() {
    for choice in [Normal, Alternative] {
        let (mut runner, thresher, bears) = wanderer_cascade();
        elect(&mut runner, thresher, choice);
        answer_cascade(&mut runner, bears, CastChoice::Decline);
        run(&mut runner);
        assert_entered(&runner, thresher, thresher_as(choice));
    }
}

/// CR 702.85a: the card that wasn't cast goes to the bottom with the other
/// exiled card, and the second cascade still resolves.
#[test]
fn cancelling_the_form_choice_of_a_cascade_bottoms_the_card() {
    let (mut runner, thresher, bears) = wanderer_cascade();
    assert_form_prompt(&runner, thresher, "{2}{W}");
    act(&mut runner, GameAction::CancelCast);
    assert_uncast(&runner, thresher, Zone::Library, thresher_as(Normal));
    let library: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert!(
        library[library.len() - 2..].contains(&thresher),
        "{library:?}"
    );
    answer_cascade(&mut runner, bears, CastChoice::Cast);
    run(&mut runner);
    assert_at_rest(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
}

// ---------------------------------------------------------------------------
// Ripple
// ---------------------------------------------------------------------------

/// P0 cast Combat Thresher with Thrumming Stone out, revealed another among the
/// top four cards, and has chosen to cast it.
struct RippleCast {
    runner: GameRunner,
    first: ObjectId,
    hit: ObjectId,
    misses: Vec<ObjectId>,
}

fn thrumming_stone_ripple() -> RippleCast {
    let mut scenario = main_phase();
    let [island, hit, forest, bears] = library(
        &mut scenario,
        P0,
        ["Island", "Combat Thresher", "Forest", "Grizzly Bears"],
    );
    scenario.add_real_card(P0, "Thrumming Stone", Zone::Battlefield, db());
    let first = scenario.add_real_card(P0, "Combat Thresher", Zone::Hand, db());
    let mut mana = vec![ManaType::Colorless; 6];
    mana.push(ManaType::White);
    pool(&mut scenario, &mana);
    let mut runner = scenario.build();
    cast_from_hand(&mut runner, first);
    elect(&mut runner, first, Normal);
    run(&mut runner);
    answer_ripple_reveal(&mut runner, CastChoice::Cast);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::Ripple { hit_card, .. },
                ..
            } if hit_card == hit
        ),
        "{:?}",
        runner.state().waiting_for
    );
    let choice = CastChoice::Cast;
    act(&mut runner, GameAction::RippleChoice { choice });
    RippleCast {
        runner,
        first,
        hit,
        misses: vec![island, forest, bears],
    }
}

/// Reveal the top four cards, or don't.
#[track_caller]
fn answer_ripple_reveal(runner: &mut GameRunner, choice: CastChoice) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::RippleRevealChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    act(runner, GameAction::RippleChoice { choice });
}

/// P0 puts exactly `expected` on the bottom, in the order listed.
#[track_caller]
fn bottom_ripple_cards(runner: &mut GameRunner, expected: &[ObjectId]) {
    let WaitingFor::RippleBottomOrder {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("no bottom order: {:?}", runner.state().waiting_for);
    };
    assert_eq!(cards.len(), expected.len());
    assert!(expected.iter().all(|id| cards.contains(id)), "{cards:?}");
    let cards = expected.to_vec();
    act(runner, GameAction::SelectCards { cards });
    let library: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert!(library.ends_with(expected), "{library:?}");
}

/// CR 701.20a: all four cards stay revealed to both players while P0 chooses.
#[track_caller]
fn assert_ripple_cards_revealed(ripple: &RippleCast) {
    let state = ripple.runner.state();
    for id in ripple.misses.iter().chain([&ripple.hit]) {
        assert_eq!(state.objects[id].zone, Zone::Library);
        assert!(state.revealed_cards.contains(id));
        for viewer in [P0, P1] {
            let view = filter_state_for_viewer(state, viewer);
            assert_eq!(view.objects[id].name, state.objects[id].name);
        }
    }
}

/// CR 702.60a: the card is cast in the chosen form and the rest go to the bottom.
#[test]
fn ripple_asks_for_the_form_with_the_cards_revealed() {
    for choice in [Normal, Alternative] {
        let mut ripple = thrumming_stone_ripple();
        assert_form_prompt(&ripple.runner, ripple.hit, "{2}{W}");
        assert_ripple_cards_revealed(&ripple);
        elect(&mut ripple.runner, ripple.hit, choice);
        bottom_ripple_cards(&mut ripple.runner, &ripple.misses);
        // The spell cast this way has ripple too.
        run(&mut ripple.runner);
        answer_ripple_reveal(&mut ripple.runner, CastChoice::Decline);
        run(&mut ripple.runner);
        assert_entered(&ripple.runner, ripple.hit, thresher_as(choice));
        assert_entered(&ripple.runner, ripple.first, thresher_as(Normal));
    }
}

/// CR 702.60a: the cancelled card wasn't cast, so it goes to the bottom with the
/// rest.
#[test]
fn cancelling_the_form_choice_of_a_ripple_bottoms_the_card() {
    let mut ripple = thrumming_stone_ripple();
    assert_form_prompt(&ripple.runner, ripple.hit, "{2}{W}");
    assert_ripple_cards_revealed(&ripple);
    act(&mut ripple.runner, GameAction::CancelCast);
    let mut uncast = ripple.misses.clone();
    uncast.push(ripple.hit);
    bottom_ripple_cards(&mut ripple.runner, &uncast);
    assert_uncast(
        &ripple.runner,
        ripple.hit,
        Zone::Library,
        thresher_as(Normal),
    );
    run(&mut ripple.runner);
    assert_entered(&ripple.runner, ripple.first, thresher_as(Normal));
}

/// Baral's Expertise casts a spell with mana value 4 or less from hand: only the
/// prototyped form of Combat Thresher fits, and no question follows the pick.
/// Serra Angel (mana value 5) is not offered.
#[test]
fn barals_expertise_casts_the_prototyped_form_from_hand() {
    let mut scenario = main_phase();
    library(&mut scenario, P0, []);
    let expertise = scenario.add_real_card(P0, "Baral's Expertise", Zone::Hand, db());
    let thresher = scenario.add_real_card(P0, "Combat Thresher", Zone::Hand, db());
    scenario.add_real_card(P0, "Serra Angel", Zone::Hand, db());
    lands(&mut scenario, ManaColor::Blue, 5);
    let mut runner = scenario.build();
    runner.cast(expertise).commit();
    run(&mut runner);
    accept_optional(&mut runner);
    let WaitingFor::EffectZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("no hand pick: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*cards, [thresher]);
    let cards = vec![thresher];
    act(&mut runner, GameAction::SelectCards { cards });
    assert_eq!(runner.state().objects[&thresher].zone, Zone::Stack);
    run(&mut runner);
    assert_entered(&runner, thresher, thresher_as(Alternative));
}

// ---------------------------------------------------------------------------
// Casts that are paid for
// ---------------------------------------------------------------------------

/// Chandra, Torch of Defiance's first ability has exiled Combat Thresher and P0,
/// with `plains` untapped Plains, has chosen to cast it as `choice`.
fn chandra_payment(
    plains: usize,
    choice: AlternativeCastDecision,
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let [thresher] = library(&mut scenario, P0, ["Combat Thresher"]);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    let plains = lands(&mut scenario, ManaColor::White, plains);
    let mut runner = scenario.build();
    activate(&mut runner, chandra, 0);
    run(&mut runner);
    accept_paid_offer(&mut runner, thresher);
    elect(&mut runner, thresher, choice);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    (runner, thresher, plains)
}

/// CR 601.2f: the form that is cast sets the cost. "If you don't" deals no
/// damage, since the card was cast.
#[test]
fn chandra_charges_the_mana_cost_of_the_chosen_form() {
    for (plains, choice, paid) in [(8, Normal, 7), (8, Alternative, 3), (3, Alternative, 3)] {
        let (mut runner, thresher, lands) = chandra_payment(plains, choice);
        act(&mut runner, GameAction::PassPriority);
        run(&mut runner);
        assert_entered(&runner, thresher, thresher_as(choice));
        let tapped = lands
            .iter()
            .filter(|id| runner.state().objects[*id].tapped)
            .count();
        assert_eq!(tapped, paid);
        assert_eq!(runner.life(P1), 20);
    }
}

/// CR 601.2f + CR 613.1e: Grand Arbiter Augustin IV ("White spells you cast cost
/// {1} less to cast.") reads the prototyped spell's color after every effect that
/// changes it. It is white, so {1}{W}; Mycosynth Lattice makes it colorless, so
/// {2}{W}. The same holds for a cast from hand and one made during a resolution.
#[test]
fn a_prototyped_spell_is_priced_by_its_color_after_other_effects() {
    for from_hand in [true, false] {
        for (lattice, paid) in [(false, 2), (true, 3)] {
            let mut scenario = main_phase();
            let [mut thresher] = library(&mut scenario, P0, ["Combat Thresher"]);
            let chandra =
                scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
            scenario.add_real_card(P0, "Grand Arbiter Augustin IV", Zone::Battlefield, db());
            if lattice {
                scenario.add_real_card(P0, "Mycosynth Lattice", Zone::Battlefield, db());
            }
            if from_hand {
                thresher = scenario.add_real_card(P0, "Combat Thresher", Zone::Hand, db());
            }
            let plains = lands(&mut scenario, ManaColor::White, 8);
            let mut runner = scenario.build();
            if from_hand {
                cast_from_hand(&mut runner, thresher);
            } else {
                activate(&mut runner, chandra, 0);
                run(&mut runner);
                accept_paid_offer(&mut runner, thresher);
                // The prompt shows the form's mana cost, not what is left to pay.
                assert_form_prompt(&runner, thresher, "{2}{W}");
            }
            let choice = Alternative;
            act(&mut runner, GameAction::ChooseAlternativeCast { choice });
            if !from_hand {
                act(&mut runner, GameAction::PassPriority);
            }
            run(&mut runner);
            assert_at_rest(&runner);
            assert!(runner.state().objects[&thresher].prototype_form.is_some());
            let tapped = plains
                .iter()
                .filter(|id| runner.state().objects[*id].tapped)
                .count();
            assert_eq!(tapped, paid, "from hand: {from_hand}, Lattice: {lattice}");
        }
    }
}

/// CR 734.1: the payment of either form can be cancelled, also when it can't be
/// paid ({7} with three lands). The card wasn't cast, so Chandra deals 2 damage.
#[test]
fn cancelling_chandras_payment_restores_the_card_and_deals_damage() {
    for (plains, choice) in [(8, Alternative), (3, Normal)] {
        let (mut runner, thresher, _) = chandra_payment(plains, choice);
        assert_eq!(runner.life(P1), 20, "REACH");
        act(&mut runner, GameAction::CancelCast);
        run(&mut runner);
        assert_at_rest(&runner);
        assert_uncast(&runner, thresher, Zone::Exile, thresher_as(Normal));
        assert_eq!(runner.life(P1), 18);
    }
}

/// Bismuth Mindrender, controlled by P0 at `life`, has dealt combat damage and
/// exiled P1's Combat Thresher. P0 has chosen to cast it.
fn mindrender_cast(life: i32) -> (GameRunner, ObjectId) {
    let mut scenario = main_phase();
    library(&mut scenario, P0, []);
    let [_, thresher] = library(&mut scenario, P1, ["Island", "Combat Thresher"]);
    let mindrender = scenario.add_real_card(P0, "Bismuth Mindrender", Zone::Battlefield, db());
    scenario.with_life(P0, life);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(mindrender, AttackTarget::Player(P1))])
        .expect("Bismuth Mindrender attacks");
    walk(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::CastOffer { .. })
    });
    accept_paid_offer(&mut runner, thresher);
    (runner, thresher)
}

/// CR 118.9: the prompt shows each form's mana cost, and says apart from that what
/// the effect charges: nothing (The Caretaker), the mana cost (Chandra), or life
/// (Bismuth Mindrender). A cast from hand is charged the costs shown.
#[test]
fn the_form_prompt_says_what_is_paid() {
    let paid = |runner: &GameRunner, card: ObjectId, prototype_cost: &str| {
        assert_form_prompt(runner, card, prototype_cost);
        let WaitingFor::AlternativeCastChoice {
            resolution_cost, ..
        } = &runner.state().waiting_for
        else {
            unreachable!("asserted above");
        };
        resolution_cost.clone()
    };

    let (runner, thresher) = caretaker_cast(P0);
    assert_eq!(
        paid(&runner, thresher, "{2}{W}"),
        Some(ResolutionCastCost::Free)
    );

    let mut scenario = main_phase();
    let [thresher] = library(&mut scenario, P0, ["Combat Thresher"]);
    let chandra = scenario.add_real_card(P0, "Chandra, Torch of Defiance", Zone::Battlefield, db());
    lands(&mut scenario, ManaColor::White, 8);
    let mut runner = scenario.build();
    activate(&mut runner, chandra, 0);
    run(&mut runner);
    accept_paid_offer(&mut runner, thresher);
    assert_eq!(
        paid(&runner, thresher, "{2}{W}"),
        Some(ResolutionCastCost::FullCost {
            mana_spend_permission: None,
            additional_cost: None,
        })
    );

    let (runner, thresher) = mindrender_cast(20);
    assert!(matches!(
        paid(&runner, thresher, "{2}{W}"),
        Some(ResolutionCastCost::Alternative {
            cost: AbilityCost::PayLife { .. }
        })
    ));

    let mut scenario = main_phase();
    let fleshgorger = scenario.add_real_card(P0, "Phyrexian Fleshgorger", Zone::Hand, db());
    lands(&mut scenario, ManaColor::Black, 7);
    let mut runner = scenario.build();
    cast_from_hand(&mut runner, fleshgorger);
    assert_eq!(paid(&runner, fleshgorger, "{1}{B}{B}"), None);
}

/// CR 118.9 + CR 719.3a: "life equal to the spell's mana value" is read from the
/// chosen form. At 5 life only 3 can be paid (CR 119.4), so nothing is asked.
#[test]
fn bismuth_mindrender_charges_life_for_the_chosen_form() {
    for (choice, paid) in [(Normal, 7), (Alternative, 3)] {
        let (mut runner, thresher) = mindrender_cast(20);
        elect(&mut runner, thresher, choice);
        run(&mut runner);
        assert_entered(&runner, thresher, thresher_as(choice));
        assert_eq!(runner.life(P0), 20 - paid);
    }

    let (mut runner, thresher) = mindrender_cast(5);
    run(&mut runner);
    assert_entered(&runner, thresher, thresher_as(Alternative));
    assert_eq!(runner.life(P0), 5 - 3);
}

// ---------------------------------------------------------------------------
// Suspend
// ---------------------------------------------------------------------------

/// Jhoira of the Ghitu suspended Combat Thresher; its last time counter is
/// removed in P0's upkeep and P0 casts it as `choice`. P0 holds Harmless
/// Offering and three Mountains.
fn suspended_thresher(choice: AlternativeCastDecision) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    library(&mut scenario, P0, []);
    library(&mut scenario, P1, []);
    let jhoira = scenario.add_real_card(P0, "Jhoira of the Ghitu", Zone::Battlefield, db());
    let thresher = scenario.add_real_card(P0, "Combat Thresher", Zone::Hand, db());
    let offering = scenario.add_real_card(P0, "Harmless Offering", Zone::Hand, db());
    lands(&mut scenario, ManaColor::Red, 3);
    pool(&mut scenario, &[ManaType::Colorless; 2]);
    let mut runner = scenario.build();
    activate(&mut runner, jhoira, 0);
    let cards = vec![thresher];
    act(&mut runner, GameAction::SelectCards { cards });
    run(&mut runner);
    let counters = runner
        .state_mut()
        .objects
        .get_mut(&thresher)
        .unwrap()
        .counters_mut(Reader::Outside);
    assert_eq!(
        counters.insert(CounterType::Time, 1),
        Some(4),
        "REACH: suspended with four; one is left for the next upkeep"
    );
    walk(&mut runner, |state| {
        state.active_player == P0 && state.phase == Phase::Upkeep
    });
    run(&mut runner);
    accept_optional(&mut runner);
    elect(&mut runner, thresher, choice);
    run(&mut runner);
    (runner, thresher, offering)
}

/// CR 702.62a + CR 719.3b: the prototyped form is no casting method, so the cast
/// is still suspend's and the creature has haste until P0 loses control of it.
#[test]
fn a_suspended_prototype_card_has_haste_in_either_form() {
    for choice in [Normal, Alternative] {
        let (mut runner, thresher, offering) = suspended_thresher(choice);
        assert_entered(&runner, thresher, thresher_as(choice));
        assert!(has_haste(&runner.state().objects[&thresher]), "{choice:?}");

        walk(&mut runner, |state| state.phase == Phase::PreCombatMain);
        runner
            .cast(offering)
            .target_player(P1)
            .target_object(thresher)
            .resolve();
        let object = &runner.state().objects[&thresher];
        assert_eq!(object.controller, P1, "REACH: P1 gained control");
        assert!(!has_haste(object), "{choice:?}");
        assert_eq!(look(&runner, thresher), thresher_as(choice));
    }
}
