//! CR 115.10a + CR 608.2d: "put a card from your graveyard on top of/on the
//! bottom of your library" without the word "target" is chosen as the
//! instruction resolves, so a card milled earlier in the same resolution can be
//! chosen. Every Oracle text is verbatim.

use std::collections::HashSet;

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{CastingPermission, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const STILLNESS_IN_MOTION: &str = "At the beginning of your upkeep, mill three cards. Then if your library has no cards in it, exile this enchantment and put five cards from your graveyard on top of your library in any order.";
const GLOWSPORE_SHAMAN: &str = "When this creature enters, mill three cards. You may put a land card from your graveyard on top of your library. (To mill a card, put the top card of your library into your graveyard.)";
const HALO_CHARGED_SKAAB: &str = "When this creature enters, each player mills two cards. Then you may put an instant, sorcery, or battle card from your graveyard on top of your library. (To mill two cards, a player puts the top two cards of their library into their graveyard.)";
const ARDENT_DUSTSPEAKER: &str = "Whenever this creature attacks, you may put an instant or sorcery card from your graveyard on the bottom of your library. If you do, exile the top two cards of your library. You may play those cards this turn.";
const NANTUKO_TRACER: &str = "When this creature enters, you may put target card from a graveyard on the bottom of its owner's library.";

fn three_players(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(phase);
    scenario
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// `player`'s library, top card first.
fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[usize::from(player.0)]
        .library
        .iter()
        .copied()
        .collect()
}

/// The completion boundary: nothing left to resolve and P0 has priority.
fn assert_complete(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must have priority, got {:?}",
        runner.state().waiting_for
    );
}

/// The trigger is on the stack and nothing was asked for as it was put there.
fn assert_trigger_waits_on_stack(runner: &GameRunner) {
    assert_eq!(runner.state().stack.len(), 1, "one trigger is on the stack");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the trigger has no target to choose, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority until a player must choose something or the stack is empty.
fn pass_to_prompt(runner: &mut GameRunner) {
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
}

/// Resolve the stack; any prompt fails the test.
fn resolve_without_prompts(runner: &mut GameRunner) {
    pass_to_prompt(runner);
    assert_complete(runner);
}

/// Answer the "you may" that must be waiting for P0.
fn answer_may(runner: &mut GameRunner, accept: bool) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice { player, .. } if player == P0),
        "P0 must be asked whether to put a card, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("P0 may answer");
}

/// P0 must choose exactly `expected_count` cards of `expected` from the
/// graveyard; choose `chosen`, in that order.
fn choose_from_graveyard(
    runner: &mut GameRunner,
    expected: &[ObjectId],
    expected_count: usize,
    chosen: &[ObjectId],
) {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        effect_kind,
        zone,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "P0 must choose from the graveyard, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*zone, Zone::Graveyard);
    assert_eq!(*effect_kind, EffectKind::PutAtLibraryPosition);
    assert_eq!(
        (*count, *min_count, *up_to),
        (expected_count, expected_count, false)
    );
    assert_eq!(
        cards.iter().copied().collect::<HashSet<_>>(),
        expected.iter().copied().collect::<HashSet<_>>()
    );
    runner
        .act(GameAction::SelectCards {
            cards: chosen.to_vec(),
        })
        .expect("the choice is legal");
}

// --- Stillness in Motion ----------------------------------------------------

struct StillnessBoard {
    runner: GameRunner,
    enchantment: ObjectId,
    /// Top card first.
    library: Vec<ObjectId>,
    graveyard: Vec<ObjectId>,
}

/// P0's upkeep with Stillness in Motion's trigger on the stack.
fn stillness_upkeep(library_size: usize, graveyard_size: usize) -> StillnessBoard {
    let mut scenario = three_players(Phase::Untap);
    let enchantment = scenario
        .add_enchantment_from_oracle(P0, "Stillness in Motion", STILLNESS_IN_MOTION)
        .id();
    let mut cards: Vec<ObjectId> = (0..library_size)
        .map(|_| scenario.add_land_to_library_top(P0, "Island").id())
        .collect();
    cards.reverse();
    let graveyard = (0..graveyard_size)
        .map(|_| scenario.add_land_to_graveyard(P0, "Mountain").id())
        .collect();
    scenario.add_land_to_graveyard(P1, "Swamp");
    let mut runner = scenario.build();
    assert_eq!(library(&runner, P0), cards);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_trigger_waits_on_stack(&runner);
    StillnessBoard {
        runner,
        enchantment,
        library: cards,
        graveyard,
    }
}

/// CR 608.2c + CR 608.2d: the five cards are chosen after the mill, so the cards
/// it milled can be among them, and they keep the order P0 chose.
#[test]
fn stillness_in_motion_puts_back_just_milled_cards_in_the_chosen_order() {
    let mut board = stillness_upkeep(3, 4);
    let milled = board.library.clone();
    let old = board.graveyard.clone();
    let runner = &mut board.runner;
    pass_to_prompt(runner);
    assert_eq!(zone(runner, board.enchantment), Zone::Exile);

    let all: Vec<ObjectId> = milled.iter().chain(&old).copied().collect();
    let chosen = [milled[2], old[1], milled[0], old[3], old[0]];
    choose_from_graveyard(runner, &all, 5, &chosen);
    assert_complete(runner);
    assert_eq!(library(runner, P0), chosen);
    assert_eq!(zone(runner, milled[1]), Zone::Graveyard);
    assert_eq!(zone(runner, old[2]), Zone::Graveyard);
}

/// CR 609.3: with only four cards in the graveyard, all four are put back.
#[test]
fn stillness_in_motion_puts_back_as_many_cards_as_there_are() {
    let mut board = stillness_upkeep(3, 1);
    let milled = board.library.clone();
    let old = board.graveyard[0];
    let runner = &mut board.runner;
    pass_to_prompt(runner);

    let chosen = [milled[1], old, milled[2], milled[0]];
    choose_from_graveyard(runner, &chosen, 4, &chosen);
    assert_complete(runner);
    assert_eq!(library(runner, P0), chosen);
}

/// With a card left in the library, nothing is asked and the enchantment stays.
#[test]
fn stillness_in_motion_only_mills_while_the_library_has_cards() {
    let mut board = stillness_upkeep(4, 5);
    let runner = &mut board.runner;
    resolve_without_prompts(runner);
    assert_eq!(zone(runner, board.enchantment), Zone::Battlefield);
    assert_eq!(library(runner, P0), [board.library[3]]);
    for &card in board.library[..3].iter().chain(&board.graveyard) {
        assert_eq!(zone(runner, card), Zone::Graveyard);
    }
}

// --- Glowspore Shaman -------------------------------------------------------

struct ShamanBoard {
    runner: GameRunner,
    /// The library's fourth card, which the mill leaves on top.
    next: ObjectId,
    /// The first card milled: a Forest, or Shock when no land is milled.
    first: ObjectId,
    /// A Swamp already in P0's graveyard, when a land is milled.
    old_land: Option<ObjectId>,
}

/// P0 casts Glowspore Shaman; its trigger mills three cards and stops at the
/// first prompt, if any.
fn cast_shaman(with_lands: bool) -> ShamanBoard {
    let mut scenario = three_players(Phase::PreCombatMain);
    let next = scenario.add_land_to_library_top(P0, "Island").id();
    scenario.add_spell_to_library_top(P0, "Divination", false);
    scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
    let (first, old_land) = if with_lands {
        (
            scenario.add_land_to_library_top(P0, "Forest").id(),
            Some(scenario.add_land_to_graveyard(P0, "Swamp").id()),
        )
    } else {
        (
            scenario.add_spell_to_library_top(P0, "Shock", true).id(),
            None,
        )
    };
    scenario.add_land_to_graveyard(P1, "Mountain");
    let shaman = scenario
        .add_creature_to_hand_from_oracle(P0, "Glowspore Shaman", 3, 1, GLOWSPORE_SHAMAN)
        .id();
    let mut runner = scenario.build();
    runner.cast(shaman).commit();
    pass_to_prompt(&mut runner);
    assert_eq!(zone(&runner, shaman), Zone::Battlefield);
    assert_eq!(zone(&runner, first), Zone::Graveyard, "the mill came first");
    assert_eq!(library(&runner, P0), [next]);
    ShamanBoard {
        runner,
        next,
        first,
        old_land,
    }
}

/// CR 608.2d: the land the same trigger milled can be chosen.
#[test]
fn glowspore_shaman_puts_back_a_land_it_just_milled() {
    let mut board = cast_shaman(true);
    let runner = &mut board.runner;
    let old_land = board.old_land.expect("the Swamp is in the graveyard");
    answer_may(runner, true);
    choose_from_graveyard(runner, &[board.first, old_land], 1, &[board.first]);
    assert_complete(runner);
    assert_eq!(library(runner, P0), [board.first, board.next]);
    assert_eq!(zone(runner, old_land), Zone::Graveyard);
}

#[test]
fn glowspore_shaman_may_leave_the_lands_in_the_graveyard() {
    let mut board = cast_shaman(true);
    let runner = &mut board.runner;
    answer_may(runner, false);
    assert_complete(runner);
    assert_eq!(library(runner, P0), [board.next]);
    assert_eq!(zone(runner, board.first), Zone::Graveyard);
}

/// CR 608.2d: with no land card in P0's graveyard the option is impossible, so
/// it isn't offered. A land in P1's graveyard doesn't count.
#[test]
fn glowspore_shaman_asks_nothing_without_a_land_card() {
    let board = cast_shaman(false);
    assert_complete(&board.runner);
    assert_eq!(library(&board.runner, P0), [board.next]);
}

// --- Halo-Charged Skaab -----------------------------------------------------

/// Each player mills, then P0 alone is asked once about P0's own graveyard.
#[test]
fn halo_charged_skaab_offers_its_controller_the_milled_spell() {
    let mut scenario = three_players(Phase::PreCombatMain);
    let bottom = scenario.add_land_to_library_top(P0, "Island").id();
    scenario.add_land_to_library_top(P0, "Island");
    let shock = scenario.add_spell_to_library_top(P0, "Shock", true).id();
    let mut others = Vec::new();
    for player in [P1, P2] {
        for _ in 0..2 {
            others.push(
                scenario
                    .add_spell_to_library_top(player, "Shock", true)
                    .id(),
            );
        }
    }
    let skaab = scenario
        .add_creature_to_hand_from_oracle(P0, "Halo-Charged Skaab", 4, 4, HALO_CHARGED_SKAAB)
        .id();
    let mut runner = scenario.build();
    runner.cast(skaab).commit();
    pass_to_prompt(&mut runner);
    for card in others {
        assert_eq!(zone(&runner, card), Zone::Graveyard, "each player milled");
    }
    answer_may(&mut runner, true);
    choose_from_graveyard(&mut runner, &[shock], 1, &[shock]);
    assert_complete(&runner);
    assert_eq!(library(&runner, P0), [shock, bottom]);
}

// --- Ardent Dustspeaker -----------------------------------------------------

struct DustspeakerBoard {
    runner: GameRunner,
    /// Top card first.
    library: Vec<ObjectId>,
    shock: Option<ObjectId>,
    divination: Option<ObjectId>,
}

/// Ardent Dustspeaker attacks P1 and its trigger resolves up to its first
/// prompt. P0's graveyard holds Grizzly Bears, plus Shock and Divination if
/// `with_spells`.
fn dustspeaker_attacks(with_spells: bool) -> DustspeakerBoard {
    let mut scenario = three_players(Phase::PreCombatMain);
    let dustspeaker = scenario
        .add_creature_from_oracle(P0, "Ardent Dustspeaker", 3, 4, ARDENT_DUSTSPEAKER)
        .id();
    let mut cards: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_land_to_library_top(P0, "Mountain").id())
        .collect();
    cards.reverse();
    scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    scenario.add_spell_to_graveyard(P1, "Shock", true);
    let (shock, divination) = if with_spells {
        (
            Some(scenario.add_spell_to_graveyard(P0, "Shock", true).id()),
            Some(
                scenario
                    .add_spell_to_graveyard(P0, "Divination", false)
                    .id(),
            ),
        )
    } else {
        (None, None)
    };
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(dustspeaker, AttackTarget::Player(P1))])
        .expect("Ardent Dustspeaker attacks P1");
    assert_trigger_waits_on_stack(&runner);
    pass_to_prompt(&mut runner);
    DustspeakerBoard {
        runner,
        library: cards,
        shock,
        divination,
    }
}

fn assert_nothing_exiled(board: &DustspeakerBoard) {
    assert_complete(&board.runner);
    assert_eq!(library(&board.runner, P0), board.library);
    assert!(board.runner.state().exile.is_empty());
}

/// The card is chosen on resolution, then "if you do" exiles the top two cards
/// and lets P0 play them.
#[test]
fn ardent_dustspeaker_accepted_exiles_two_playable_cards() {
    let mut board = dustspeaker_attacks(true);
    let shock = board.shock.expect("Shock is in the graveyard");
    let divination = board.divination.expect("Divination is in the graveyard");
    let runner = &mut board.runner;
    answer_may(runner, true);
    choose_from_graveyard(runner, &[shock, divination], 1, &[divination]);
    assert_complete(runner);
    assert_eq!(library(runner, P0), [board.library[2], divination]);
    assert_eq!(zone(runner, shock), Zone::Graveyard);
    for card in &board.library[..2] {
        let object = &runner.state().objects[card];
        assert_eq!(object.zone, Zone::Exile);
        assert!(
            object
                .casting_permissions
                .iter()
                .any(|permission| matches!(permission, CastingPermission::PlayFromExile { .. })),
            "P0 may play the exiled card"
        );
    }
}

#[test]
fn ardent_dustspeaker_declined_exiles_nothing() {
    let mut board = dustspeaker_attacks(true);
    answer_may(&mut board.runner, false);
    assert_nothing_exiled(&board);
    let shock = board.shock.expect("Shock is in the graveyard");
    assert_eq!(zone(&board.runner, shock), Zone::Graveyard);
}

/// CR 608.2d: with no instant or sorcery card in P0's graveyard the put is
/// impossible, so nothing is asked and "if you do" is false.
#[test]
fn ardent_dustspeaker_without_a_spell_card_exiles_nothing() {
    let board = dustspeaker_attacks(false);
    assert_nothing_exiled(&board);
}

// --- Nantuko Tracer ---------------------------------------------------------

/// CR 115.10a: "target card from a graveyard" is still chosen as the trigger goes
/// on the stack, and P0's own empty graveyard doesn't make the put impossible.
#[test]
fn nantuko_tracer_still_targets_a_card_in_another_graveyard() {
    let mut scenario = three_players(Phase::PreCombatMain);
    let bottom = scenario.add_land_to_library_top(P1, "Forest").id();
    let target = scenario.add_land_to_graveyard(P1, "Swamp").id();
    let other = scenario.add_land_to_graveyard(P2, "Island").id();
    let tracer = scenario
        .add_creature_to_hand_from_oracle(P0, "Nantuko Tracer", 2, 1, NANTUKO_TRACER)
        .id();
    let mut runner = scenario.build();
    runner.cast(tracer).commit();
    pass_to_prompt(&mut runner);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::TriggerTargetSelection { player, .. } if player == P0),
        "P0 must choose the target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("a card in P1's graveyard is a legal target");
    pass_to_prompt(&mut runner);
    answer_may(&mut runner, true);
    assert_complete(&runner);
    assert_eq!(library(&runner, P1), [bottom, target]);
    assert_eq!(zone(&runner, other), Zone::Graveyard);
}
