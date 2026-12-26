//! CR 118.3 + CR 118.12 + CR 608.2d: "you may [pay mana and] exile N cards from
//! your graveyard. If/When you do, …" is a cost paid on resolution, so it can't
//! be chosen while the graveyard can't supply N cards. CR 608.2g: when the
//! option also pays mana, a mana ability activated first may still add cards, so
//! then a short graveyard is offered, and accepting it while it is still short
//! pays nothing and does not count as done.

use engine::game::object_reads::Reader;
use engine::game::printed_cards::snapshot_object_face;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{ManaChoice, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FRONT_NAME: &str = "Ultimecia, Time Sorceress";
const BACK_NAME: &str = "Ultimecia, Omnipotent";

const FRONT_ORACLE: &str = "Whenever Ultimecia enters or attacks, surveil 2. (Look at the top two cards of your library, then put any number of them into your graveyard and the rest on top of your library in any order.)\nAt the beginning of your end step, you may pay {4}{U}{U}{B}{B} and exile eight cards from your graveyard. If you do, transform Ultimecia.";

const BACK_ORACLE: &str = "Menace (This creature can't be blocked except by two or more creatures.)\nTime Compression \u{2014} When this creature transforms into Ultimecia, Omnipotent, take an extra turn after this one.";

const AEGIS_SCULPTOR: &str = "Flying\nWard {2} (Whenever this creature becomes the target of a spell or ability an opponent controls, counter it unless that player pays {2}.)\nAt the beginning of your upkeep, you may exile two cards from your graveyard. If you do, put a +1/+1 counter on this creature.";

const YOUNG_NECROMANCER: &str = "When this creature enters, you may exile two cards from your graveyard. When you do, return target creature card from your graveyard to the battlefield.";

const BOG_WRECKAGE: &str =
    "This land enters tapped.\n{T}: Add {B}.\n{T}, Sacrifice this land: Add one mana of any color.";

const LOTUS_PETAL: &str = "{T}, Sacrifice this artifact: Add one mana of any color.";

const PHYREXIAN_ALTAR: &str = "Sacrifice a creature: Add one mana of any color.";

const JACK_O_LANTERN: &str = "{1}, {T}, Sacrifice this artifact: Exile up to one target card from a graveyard. Draw a card.\n{1}, Exile this card from your graveyard: Add one mana of any color.";

struct Board {
    runner: GameRunner,
    ultimecia: ObjectId,
    lands: Vec<ObjectId>,
    /// P0's graveyard before the end step.
    graveyard: Vec<ObjectId>,
}

/// Ultimecia with `islands` Islands, `swamps` Swamps and `bears` Grizzly Bears
/// in P0's graveyard, plus whatever `extra` adds, in P0's second main phase.
fn main_phase_board<T>(
    islands: usize,
    swamps: usize,
    bears: usize,
    extra: impl FnOnce(&mut GameScenario) -> T,
) -> (Board, T) {
    let mut back_scenario = GameScenario::new();
    let back_id = {
        let mut builder = back_scenario.add_creature(P0, BACK_NAME, 7, 7);
        builder.as_legendary();
        builder.with_subtypes(vec!["Nightmare", "Warlock"]);
        builder.from_oracle_text_with_keywords(&["Menace"], BACK_ORACLE);
        builder.id()
    };
    let mut back_face = snapshot_object_face(&back_scenario.build().state().objects[&back_id]);
    back_face.layout_kind = Some(LayoutKind::Transform);

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let ultimecia = {
        let mut builder = scenario.add_creature(P0, FRONT_NAME, 4, 5);
        builder.as_legendary();
        builder.with_subtypes(vec!["Human", "Warlock"]);
        builder.from_oracle_text(FRONT_ORACLE);
        builder.id()
    };
    let mut lands = Vec::new();
    for (color, count) in [(ManaColor::Blue, islands), (ManaColor::Black, swamps)] {
        for _ in 0..count {
            lands.push(scenario.add_basic_land(P0, color));
        }
    }
    for _ in 0..bears {
        scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    }
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_card_to_library_top(player, "Island");
        }
    }
    let extra = extra(&mut scenario);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&ultimecia)
        .expect("Ultimecia is on the battlefield")
        .back_face = Some(back_face);
    let graveyard = graveyard(&runner);

    (
        Board {
            runner,
            ultimecia,
            lands,
            graveyard,
        },
        extra,
    )
}

/// Resolves Ultimecia's end-step trigger up to its "you may" or off the stack.
fn resolve_end_step_trigger(board: &mut Board) {
    let runner = &mut board.runner;
    runner.advance_to_phase(Phase::End);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(
        triggers_on_stack(runner, board.ultimecia),
        1,
        "reach: her trigger"
    );
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
}

/// [`main_phase_board`] after [`resolve_end_step_trigger`].
fn end_step_board<T>(
    islands: usize,
    swamps: usize,
    bears: usize,
    extra: impl FnOnce(&mut GameScenario) -> T,
) -> (Board, T) {
    let (mut board, extra) = main_phase_board(islands, swamps, bears, extra);
    resolve_end_step_trigger(&mut board);
    (board, extra)
}

fn triggers_on_stack(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn graveyard(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[0]
        .graveyard
        .iter()
        .copied()
        .collect()
}

fn tapped_lands(board: &Board) -> usize {
    board
        .lands
        .iter()
        .filter(|id| board.runner.state().objects[*id].tapped)
        .count()
}

fn floating_mana(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn assert_offered(runner: &GameRunner, source: ObjectId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == source
        ),
        "P0 is offered the option; got {:?}",
        runner.state().waiting_for
    );
}

/// The trigger is gone without an open prompt and P0 has priority.
fn assert_finished(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "the trigger left the stack"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

/// Nothing of Ultimecia's option was paid and she did not transform.
fn assert_nothing_paid(board: &Board) {
    let state = board.runner.state();
    assert_finished(&board.runner);
    assert_eq!(tapped_lands(board), 0, "no land is tapped");
    assert_eq!(floating_mana(&board.runner), 0);
    assert_eq!(graveyard(&board.runner), board.graveyard);
    assert!(state.exile.is_empty(), "no card is exiled");
    assert!(!state.objects[&board.ultimecia].transformed);
    assert_eq!(state.objects[&board.ultimecia].name, FRONT_NAME);
    assert!(state.extra_turns.is_empty());
}

fn accept(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the option");
}

/// Accepts Ultimecia's option, exiles eight cards and checks that she
/// transformed.
fn accept_and_complete(board: &mut Board) {
    assert_offered(&board.runner, board.ultimecia);
    accept(&mut board.runner);
    if matches!(
        board.runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ) {
        board
            .runner
            .act(GameAction::PassPriority)
            .expect("pay from untapped lands");
    }
    let chosen: Vec<ObjectId> = match &board.runner.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player: P0,
            cards,
            count: 8,
            zone: Zone::Graveyard,
            ..
        } => cards.iter().take(8).copied().collect(),
        other => panic!("expected P0's eight-card choice, got {other:?}"),
    };
    board
        .runner
        .act(GameAction::SelectCards {
            cards: chosen.clone(),
        })
        .expect("exile the chosen cards");

    let state = board.runner.state();
    assert!(chosen
        .iter()
        .all(|id| state.objects[id].zone == Zone::Exile));
    assert_eq!(state.exile.len(), 8);
    assert!(state.objects[&board.ultimecia].transformed);
    assert_eq!(state.objects[&board.ultimecia].name, BACK_NAME);
}

/// Activates a mana ability of `source`.
fn activate_mana_ability(runner: &mut GameRunner, source: ObjectId, ability_index: usize) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: Default::default(),
        })
        .expect("activate the mana ability");
}

fn choose_color(runner: &mut GameRunner, color: ManaType) {
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        })
        .expect("choose the color");
}

/// Passes through the rest of this turn until the next one starts.
fn pass_to_next_turn(runner: &mut GameRunner) {
    for _ in 0..64 {
        let result = runner
            .act(GameAction::PassPriority)
            .expect("advance the turn");
        if result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::TurnStarted { .. }))
        {
            return;
        }
    }
    panic!("the next turn never started");
}

fn lotus_petals<const N: usize>(scenario: &mut GameScenario) -> [ObjectId; N] {
    std::array::from_fn(|_| {
        scenario
            .add_artifact_from_oracle(P0, "Lotus Petal", LOTUS_PETAL)
            .id()
    })
}

fn bog_wreckage(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_land_from_oracle(P0, "Bog Wreckage", BOG_WRECKAGE)
        .id()
}

/// CR 118.3 + CR 608.2d: with seven cards or none, and only basic lands to make
/// the mana, eight cards can't be exiled. The option isn't offered, nothing is
/// paid, she doesn't transform and P1 takes the next turn.
#[test]
fn ultimecia_with_a_short_graveyard_is_not_offered() {
    for cards in [7, 0] {
        let (mut board, ()) = end_step_board(4, 4, cards, |_| ());
        assert_eq!(board.graveyard.len(), cards);
        assert_nothing_paid(&board);

        pass_to_next_turn(&mut board.runner);
        assert_eq!(board.runner.state().active_player, P1);
    }
}

/// Boundary: exactly eight cards pay the option.
#[test]
fn ultimecia_with_exactly_eight_cards_is_offered_and_completes() {
    let (mut board, ()) = end_step_board(4, 4, 8, |_| ());
    accept_and_complete(&mut board);
    assert_eq!(tapped_lands(&board), 8);
}

/// CR 608.2g: one Lotus Petal sacrificed for the payment is the eighth card.
#[test]
fn lotus_petal_supplies_the_eighth_card() {
    let (mut board, [petal]) = end_step_board(4, 4, 7, lotus_petals::<1>);
    accept_and_complete(&mut board);
    assert_eq!(board.runner.state().objects[&petal].zone, Zone::Exile);
    assert_eq!(tapped_lands(&board), 7);
    assert_eq!(floating_mana(&board.runner), 0);
}

/// One Lotus Petal can't make six cards eight. The offer doesn't count the cards
/// activations could add, so the option is offered, but accepting pays nothing.
#[test]
fn one_lotus_petal_with_six_cards_pays_nothing() {
    let (mut board, [petal]) = end_step_board(4, 4, 6, lotus_petals::<1>);
    assert_offered(&board.runner, board.ultimecia);
    accept(&mut board.runner);
    assert_nothing_paid(&board);
    assert_eq!(board.runner.state().objects[&petal].zone, Zone::Battlefield);
}

/// CR 118.3: with six cards and both Lotus Petals still on the battlefield,
/// accepting at once pays nothing.
#[test]
fn two_lotus_petals_accepted_at_once_pay_nothing() {
    let (mut board, petals) = end_step_board(4, 4, 6, lotus_petals::<2>);
    assert_offered(&board.runner, board.ultimecia);
    accept(&mut board.runner);
    assert_nothing_paid(&board);
    for petal in petals {
        assert_eq!(board.runner.state().objects[&petal].zone, Zone::Battlefield);
    }
}

/// CR 608.2g: sacrificing both Lotus Petals first makes six cards eight.
#[test]
fn two_lotus_petals_sacrificed_first_complete_the_option() {
    let (mut board, petals) = end_step_board(4, 4, 6, lotus_petals::<2>);
    for (petal, color) in petals.into_iter().zip([ManaType::Blue, ManaType::Black]) {
        assert_offered(&board.runner, board.ultimecia);
        activate_mana_ability(&mut board.runner, petal, 0);
        choose_color(&mut board.runner, color);
        assert_eq!(board.runner.state().objects[&petal].zone, Zone::Graveyard);
    }
    assert_eq!(floating_mana(&board.runner), 2);
    accept_and_complete(&mut board);
    assert_eq!(tapped_lands(&board), 6);
    assert_eq!(floating_mana(&board.runner), 0);
}

/// Bog Wreckage has a second mana ability that sacrifices it. CR 118.3:
/// accepting before using it, with seven cards, pays nothing.
#[test]
fn bog_wreckage_accepted_at_once_pays_nothing() {
    let (mut board, wreckage) = end_step_board(4, 3, 7, bog_wreckage);
    assert_offered(&board.runner, board.ultimecia);
    accept(&mut board.runner);
    assert_nothing_paid(&board);
    let wreckage = &board.runner.state().objects[&wreckage];
    assert_eq!(wreckage.zone, Zone::Battlefield);
    assert!(!wreckage.tapped);
}

/// CR 608.2g: sacrificing Bog Wreckage for mana first makes the eighth card, and
/// its mana with the seven basic lands pays the rest.
#[test]
fn bog_wreckage_sacrificed_first_completes_the_option() {
    let (mut board, wreckage) = end_step_board(4, 3, 7, bog_wreckage);
    assert_offered(&board.runner, board.ultimecia);
    activate_mana_ability(&mut board.runner, wreckage, 1);
    choose_color(&mut board.runner, ManaType::Black);
    assert_eq!(
        board.runner.state().objects[&wreckage].zone,
        Zone::Graveyard
    );
    assert_eq!(floating_mana(&board.runner), 1);
    accept_and_complete(&mut board);
    assert_eq!(tapped_lands(&board), 7);
    assert_eq!(floating_mana(&board.runner), 0);
}

/// CR 118.3: a tapped Bog Wreckage can activate neither ability, so it can't add
/// the eighth card and the option isn't offered.
#[test]
fn tapped_bog_wreckage_does_not_keep_the_offer_open() {
    let (mut board, wreckage) = main_phase_board(4, 4, 7, bog_wreckage);
    activate_mana_ability(&mut board.runner, wreckage, 0);
    resolve_end_step_trigger(&mut board);
    assert!(board.runner.state().objects[&wreckage].tapped);
    assert_nothing_paid(&board);
}

/// Phyrexian Altar and a Grizzly Bears on the battlefield, seven cards in the
/// graveyard.
fn altar_board() -> (Board, [ObjectId; 2]) {
    end_step_board(4, 4, 7, |scenario| {
        [
            scenario
                .add_artifact_from_oracle(P0, "Phyrexian Altar", PHYREXIAN_ALTAR)
                .id(),
            scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        ]
    })
}

/// CR 118.3: auto-tap doesn't use Phyrexian Altar, so accepting at once pays
/// nothing.
#[test]
fn phyrexian_altar_accepted_at_once_pays_nothing() {
    let (mut board, [_, bears]) = altar_board();
    assert_offered(&board.runner, board.ultimecia);
    accept(&mut board.runner);
    assert_nothing_paid(&board);
    assert_eq!(board.runner.state().objects[&bears].zone, Zone::Battlefield);
}

/// CR 608.2g: the creature sacrificed to Phyrexian Altar is the eighth card.
#[test]
fn phyrexian_altar_used_first_completes_the_option() {
    let (mut board, [altar, bears]) = altar_board();
    assert_offered(&board.runner, board.ultimecia);
    activate_mana_ability(&mut board.runner, altar, 0);
    board
        .runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("sacrifice the Grizzly Bears");
    choose_color(&mut board.runner, ManaType::Blue);
    assert_eq!(board.runner.state().objects[&bears].zone, Zone::Graveyard);
    accept_and_complete(&mut board);
    assert_eq!(tapped_lands(&board), 7);
    assert_eq!(floating_mana(&board.runner), 0);
}

/// CR 118.3 + CR 608.2d: Jack-o'-Lantern, one of the eight cards, is exiled for
/// mana at the offer. Seven remain, so accepting then pays nothing more.
#[test]
fn offer_gone_stale_after_a_graveyard_mana_ability_pays_nothing() {
    let (mut board, lantern) = end_step_board(4, 4, 7, |scenario| {
        scenario
            .add_artifact_to_graveyard(P0, "Jack-o'-Lantern")
            .from_oracle_text(JACK_O_LANTERN)
            .id()
    });
    assert_eq!(board.graveyard.len(), 8);
    assert_offered(&board.runner, board.ultimecia);
    activate_mana_ability(&mut board.runner, lantern, 1);
    choose_color(&mut board.runner, ManaType::Black);
    assert_offered(&board.runner, board.ultimecia);
    assert_eq!(board.runner.state().objects[&lantern].zone, Zone::Exile);
    assert_eq!(tapped_lands(&board), 1, "its {{1}} is paid from a land");

    accept(&mut board.runner);
    assert_finished(&board.runner);
    assert_eq!(tapped_lands(&board), 1, "no further land is tapped");
    assert_eq!(floating_mana(&board.runner), 1);
    assert_eq!(graveyard(&board.runner).len(), 7);
    assert_eq!(board.runner.state().exile.len(), 1);
    let ultimecia = &board.runner.state().objects[&board.ultimecia];
    assert!(!ultimecia.transformed);
    assert!(board.runner.state().extra_turns.is_empty());
}

/// Aegis Sculptor's upkeep trigger over `cards` Grizzly Bears, resolved up to
/// its "you may" or off the stack.
fn aegis_sculptor_upkeep(cards: usize) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let sculptor = scenario
        .add_creature(P0, "Aegis Sculptor", 2, 3)
        .from_oracle_text(AEGIS_SCULPTOR)
        .id();
    for _ in 0..cards {
        scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    }
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        triggers_on_stack(&runner, sculptor),
        1,
        "reach: its trigger"
    );
    runner.advance_until_stack_empty();
    (runner, sculptor)
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// CR 118.3 + CR 608.2d: one card can't pay "exile two cards", so there is no
/// offer and no counter.
#[test]
fn aegis_sculptor_with_one_card_is_not_offered() {
    let (runner, sculptor) = aegis_sculptor_upkeep(1);
    assert_finished(&runner);
    assert_eq!(graveyard(&runner).len(), 1);
    assert!(runner.state().exile.is_empty());
    assert_eq!(plus_counters(&runner, sculptor), 0);
}

/// Control: two cards pay it.
#[test]
fn aegis_sculptor_with_two_cards_is_offered_and_completes() {
    let (mut runner, sculptor) = aegis_sculptor_upkeep(2);
    assert_offered(&runner, sculptor);
    let cards = graveyard(&runner);
    accept(&mut runner);
    runner
        .act(GameAction::SelectCards { cards })
        .expect("exile both cards");
    assert_finished(&runner);
    assert!(graveyard(&runner).is_empty());
    assert_eq!(runner.state().exile.len(), 2);
    assert_eq!(plus_counters(&runner, sculptor), 1);
}

/// Young Necromancer cast over `cards` Grizzly Bears, its enters trigger
/// resolved up to its "you may" or off the stack.
fn young_necromancer_enters(cards: usize) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let necromancer = scenario
        .add_creature_to_hand_from_oracle(P0, "Young Necromancer", 2, 3, YOUNG_NECROMANCER)
        .with_mana_cost(ManaCost::zero())
        .id();
    for _ in 0..cards {
        scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    }
    let mut runner = scenario.build();
    runner.cast(necromancer).commit();
    runner.pass_both_players();
    assert_eq!(
        triggers_on_stack(&runner, necromancer),
        1,
        "reach: its enters trigger"
    );
    runner.advance_until_stack_empty();
    (runner, necromancer)
}

/// CR 118.3 + CR 608.2d: with one creature card Young Necromancer's exile can't
/// be chosen, so "When you do" doesn't trigger and the card stays put.
#[test]
fn young_necromancer_with_one_card_is_not_offered() {
    let (runner, _) = young_necromancer_enters(1);
    assert_finished(&runner);
    assert_eq!(graveyard(&runner).len(), 1);
    assert!(runner.state().exile.is_empty());
}

/// Control: with two cards the exile is offered.
#[test]
fn young_necromancer_with_two_cards_is_offered() {
    let (runner, necromancer) = young_necromancer_enters(2);
    assert_offered(&runner, necromancer);
}
