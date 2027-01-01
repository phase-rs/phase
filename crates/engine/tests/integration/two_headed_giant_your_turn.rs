//! CR 805.4 + CR 805.4a: on a shared team turn the whole team is the active team,
//! so "your turn", "your upkeep" and "your end step" hold for every member, not
//! only for the seat in `active_player`.
//!
//! In Two-Headed Giant P0/P1 face P2/P3. P1 is the teammate who never holds
//! `active_player` on their own team's turn here, and acts through `apply` as
//! themselves. Card text is each face's full printed Oracle text.

use engine::ai_support;
use engine::game::engine as game_engine;
use engine::game::engine::EngineError;
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{ActionResult, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const FORCE_OF_NEGATION: &str = "If it's not your turn, you may exile a blue card from your hand rather than pay this spell's mana cost.\nCounter target noncreature spell. If that spell is countered this way, exile it instead of putting it into its owner's graveyard.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const MINE_COLLAPSE: &str = "If it's your turn, you may sacrifice a Mountain rather than pay this spell's mana cost.\nMine Collapse deals 5 damage to target creature or planeswalker.";
const DISRUPTING_SCEPTER: &str =
    "{3}, {T}: Target player discards a card. Activate only during your turn.";
const HAMMER_OF_BOGARDAN: &str = "Hammer of Bogardan deals 3 damage to any target.\n{2}{R}{R}{R}: Return this card from your graveyard to your hand. Activate only during your upkeep.";
const SEEDTIME: &str = "Cast this spell only during your turn.\nTake an extra turn after this one if an opponent cast a blue spell this turn.";
const NECROLOGIA: &str = "Cast this spell only during your end step.\nAs an additional cost to cast this spell, pay X life.\nDraw X cards.";
const HORNED_LOCH_WHALE: &str =
    "Flash\nWard {2}\nThis creature enters tapped unless it's your turn.";
const STARTING_TOWN: &str = "This land enters tapped unless it's your first, second, or third turn of the game.\n{T}: Add {C}.\n{T}, Pay 1 life: Add one mana of any color.";
const GROWTH_SPIRAL: &str =
    "Draw a card. You may put a land card from your hand onto the battlefield.";
const SERRA_AVENGER: &str = "You can't cast Serra Avenger during your first, second, or third turns of the game.\nFlying, vigilance";
const BLOODLETTER: &str = "Flying\nIf an opponent would lose life during your turn, they lose twice that much life instead. (Damage causes loss of life.)";
const ESIX: &str = "Flying\nThe first time you would create one or more tokens during each of your turns, you may instead choose a creature other than Esix and create that many tokens that are copies of that creature.";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";

fn two_headed_giant(phase: Phase) -> GameScenario {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(phase);
    sc
}

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn pool(sc: &mut GameScenario, player: PlayerId, types: &[ManaType]) {
    sc.with_mana_pool(
        player,
        types
            .iter()
            .map(|&t| ManaUnit::new(t, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn set_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn apply(
    runner: &mut GameRunner,
    player: PlayerId,
    action: GameAction,
) -> Result<ActionResult, EngineError> {
    game_engine::apply(runner.state_mut(), player, action)
}

fn pass(runner: &mut GameRunner, player: PlayerId) {
    apply(runner, player, GameAction::PassPriority).expect("priority pass");
}

/// P2's team holds the turn and has passed, so P0's team holds priority.
fn opposing_turn_with_priority_to_team_a(runner: &mut GameRunner) {
    set_turn(runner, P2);
    pass(runner, P2);
    pass(runner, P3);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0 || player == P1
        ),
        "team A must hold priority, got {:?}",
        runner.state().waiting_for
    );
}

fn cast(
    runner: &mut GameRunner,
    player: PlayerId,
    spell: ObjectId,
) -> Result<ActionResult, EngineError> {
    let card_id = runner.state().objects[&spell].card_id;
    apply(
        runner,
        player,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
}

fn activate(
    runner: &mut GameRunner,
    player: PlayerId,
    source: ObjectId,
    ability_index: usize,
) -> Result<ActionResult, EngineError> {
    apply(
        runner,
        player,
        GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    )
}

/// Pass as whoever holds priority until the stack empties or a prompt is raised.
fn pass_until_prompt_or_empty(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            return;
        }
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            return;
        };
        pass(runner, player);
    }
    panic!(
        "the stack did not settle, got {:?}",
        runner.state().waiting_for
    );
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty, got {:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
}

fn resolve_stack(runner: &mut GameRunner) {
    pass_until_prompt_or_empty(runner);
    assert_settled(runner);
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn on_stack_under(runner: &GameRunner, source: ObjectId, player: PlayerId) -> bool {
    runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == source && entry.controller == player)
}

struct Negation {
    runner: GameRunner,
    force: [ObjectId; 2],
    blue: [ObjectId; 2],
    shock: ObjectId,
}

/// P0 and P1 each hold Force of Negation and a blue card; P2 holds Shock.
fn negation_board(format: FormatConfig, players: u8, p1_mana: &[ManaType]) -> Negation {
    let mut sc = GameScenario::new_with_format(format, players, 42);
    sc.at_phase(Phase::PreCombatMain);
    let mut force = [ObjectId(0); 2];
    let mut blue = [ObjectId(0); 2];
    for (i, player) in [P0, P1].into_iter().enumerate() {
        force[i] = sc
            .add_spell_to_hand_from_oracle(player, "Force of Negation", true, FORCE_OF_NEGATION)
            .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 1))
            .id();
        blue[i] = sc
            .add_spell_to_hand(player, "Blue Card", true)
            .with_mana_cost(cost(&[ManaCostShard::Blue], 0))
            .id();
    }
    let shock = sc
        .add_spell_to_hand_from_oracle(P2, "Shock", true, SHOCK)
        .with_mana_cost(cost(&[ManaCostShard::Red], 0))
        .id();
    pool(&mut sc, P2, &[ManaType::Red]);
    pool(&mut sc, P1, p1_mana);
    Negation {
        runner: sc.build(),
        force,
        blue,
        shock,
    }
}

fn cast_shock_at_p0(board: &mut Negation) {
    cast(&mut board.runner, P2, board.shock).expect("P2 casts Shock");
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::TargetSelection { player, .. } if player == P2
        ),
        "got {:?}",
        board.runner.state().waiting_for
    );
    apply(
        &mut board.runner,
        P2,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P0)],
        },
    )
    .expect("Shock targets P0");
    assert!(on_stack_under(&board.runner, board.shock, P2));
}

/// P2 casts Shock on the team's (P0's) turn and P2's team passes.
fn shock_on_the_teams_turn(board: &mut Negation) {
    set_turn(&mut board.runner, P0);
    pass(&mut board.runner, P0);
    pass(&mut board.runner, P1);
    cast_shock_at_p0(board);
    pass(&mut board.runner, P2);
    pass(&mut board.runner, P3);
}

/// P2 casts Shock on their own turn and P2's team passes.
fn shock_on_the_opposing_turn(board: &mut Negation) {
    set_turn(&mut board.runner, P2);
    cast_shock_at_p0(board);
    pass(&mut board.runner, P2);
    pass(&mut board.runner, P3);
}

/// Cast Force of Negation for its alternative cost and resolve it.
fn pitch_and_resolve(board: &mut Negation, player: PlayerId, seat: usize) {
    let (force, blue) = (board.force[seat], board.blue[seat]);
    cast(&mut board.runner, player, force).expect("the alternative cost is available");
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { player: p, .. } if p == player
        ),
        "got {:?}",
        board.runner.state().waiting_for
    );
    apply(
        &mut board.runner,
        player,
        GameAction::DecideOptionalCost { index: 0 },
    )
    .expect("choose the alternative cost");
    let WaitingFor::PayCost {
        player: payer,
        ref choices,
        ..
    } = board.runner.state().waiting_for
    else {
        panic!(
            "expected PayCost, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(payer, player);
    assert_eq!(choices, &[blue]);
    apply(
        &mut board.runner,
        player,
        GameAction::SelectCards { cards: vec![blue] },
    )
    .expect("exile the blue card");
    resolve_stack(&mut board.runner);
    assert_eq!(zone(&board.runner, blue), Zone::Exile);
    assert_eq!(zone(&board.runner, board.shock), Zone::Exile);
}

fn offers_cast(runner: &GameRunner, viewer: PlayerId, spell: ObjectId) -> bool {
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), viewer);
    actions
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == spell))
}

#[test]
fn force_of_negation_has_no_free_cost_on_the_teams_turn() {
    for (player, seat) in [(P1, 1), (P0, 0)] {
        let mut board = negation_board(FormatConfig::two_headed_giant(), 4, &[]);
        shock_on_the_teams_turn(&mut board);
        assert!(!offers_cast(&board.runner, P1, board.force[1]));
        let result = cast(&mut board.runner, player, board.force[seat]);
        assert!(
            matches!(result, Err(EngineError::ActionNotAllowed(_))),
            "{player:?} must pay mana on the team's turn, got {result:?}"
        );
        assert_eq!(zone(&board.runner, board.blue[seat]), Zone::Hand);
    }

    // Reach: with the mana, the same cast is legal and asks no cost question.
    let mut board = negation_board(
        FormatConfig::two_headed_giant(),
        4,
        &[ManaType::Blue, ManaType::Blue, ManaType::Colorless],
    );
    shock_on_the_teams_turn(&mut board);
    cast(&mut board.runner, P1, board.force[1]).expect("P1 pays mana");
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ),
        "got {:?}",
        board.runner.state().waiting_for
    );
    assert!(on_stack_under(&board.runner, board.force[1], P1));
    assert_eq!(zone(&board.runner, board.blue[1]), Zone::Hand);

    for (player, seat) in [(P1, 1), (P0, 0)] {
        let mut board = negation_board(FormatConfig::two_headed_giant(), 4, &[]);
        shock_on_the_opposing_turn(&mut board);
        if player == P1 {
            assert!(offers_cast(&board.runner, P1, board.force[1]));
        }
        pitch_and_resolve(&mut board, player, seat);
    }
}

#[test]
fn force_of_negation_in_free_for_all() {
    let mut board = negation_board(FormatConfig::free_for_all(), 3, &[]);
    set_turn(&mut board.runner, P0);
    pass(&mut board.runner, P0);
    pass(&mut board.runner, P1);
    cast_shock_at_p0(&mut board);
    pass(&mut board.runner, P2);

    let result = cast(&mut board.runner, P0, board.force[0]);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "P0 must pay mana on their own turn, got {result:?}"
    );
    assert_eq!(zone(&board.runner, board.blue[0]), Zone::Hand);
    pass(&mut board.runner, P0);
    pitch_and_resolve(&mut board, P1, 1);
}

#[test]
fn mine_collapse_sacrifices_a_mountain_on_the_teams_turn() {
    let board = || {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        let spell = sc
            .add_spell_to_hand_from_oracle(P1, "Mine Collapse", true, MINE_COLLAPSE)
            .with_mana_cost(cost(&[ManaCostShard::Red], 3))
            .id();
        let mountain = sc.add_basic_land(P1, ManaColor::Red);
        sc.add_creature(P2, "Target", 2, 2);
        (sc.build(), spell, mountain)
    };

    let (mut runner, spell, mountain) = board();
    set_turn(&mut runner, P0);
    cast(&mut runner, P1, spell).expect("the sacrifice cost is available");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { player, .. } if player == P1
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    apply(&mut runner, P1, GameAction::DecideOptionalCost { index: 0 })
        .expect("choose the alternative cost");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost { player, .. } if player == P1
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    apply(
        &mut runner,
        P1,
        GameAction::SelectCards {
            cards: vec![mountain],
        },
    )
    .expect("sacrifice the Mountain");
    assert_eq!(zone(&runner, mountain), Zone::Graveyard);
    assert!(on_stack_under(&runner, spell, P1));

    let (mut runner, spell, mountain) = board();
    opposing_turn_with_priority_to_team_a(&mut runner);
    let result = cast(&mut runner, P1, spell);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );
    assert_eq!(zone(&runner, mountain), Zone::Battlefield);
}

#[test]
fn disrupting_scepter_works_on_the_teams_turn() {
    let board = || {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        let scepter = sc
            .add_artifact_from_oracle(P1, "Disrupting Scepter", DISRUPTING_SCEPTER)
            .id();
        pool(&mut sc, P1, &[ManaType::Colorless; 3]);
        (sc.build(), scepter)
    };
    let offered = |runner: &GameRunner, scepter: ObjectId| {
        let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
        actions.iter().any(
            |a| matches!(a, GameAction::ActivateAbility { source_id, .. } if *source_id == scepter),
        )
    };

    let (mut runner, scepter) = board();
    set_turn(&mut runner, P0);
    assert!(offered(&runner, scepter));
    activate(&mut runner, P1, scepter, 0).expect("P1 activates on the team's turn");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player, .. } if player == P1
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    apply(
        &mut runner,
        P1,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P2)],
        },
    )
    .expect("target P2");
    assert!(on_stack_under(&runner, scepter, P1));

    let (mut runner, scepter) = board();
    opposing_turn_with_priority_to_team_a(&mut runner);
    assert!(!offered(&runner, scepter));
    let result = activate(&mut runner, P1, scepter, 0);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );
}

#[test]
fn hammer_of_bogardan_returns_in_the_teams_upkeep() {
    let board = |phase: Phase| {
        let mut sc = two_headed_giant(phase);
        let hammer = sc
            .add_spell_to_graveyard(P1, "Hammer of Bogardan", false)
            .from_oracle_text(HAMMER_OF_BOGARDAN)
            .with_mana_cost(cost(&[ManaCostShard::Red, ManaCostShard::Red], 1))
            .id();
        pool(
            &mut sc,
            P1,
            &[
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        let runner = sc.build();
        let index = runner.state().objects[&hammer]
            .abilities
            .iter()
            .position(|a| a.kind == AbilityKind::Activated)
            .expect("Hammer's return ability");
        (runner, hammer, index)
    };

    let (mut runner, hammer, index) = board(Phase::Upkeep);
    set_turn(&mut runner, P0);
    activate(&mut runner, P1, hammer, index).expect("P1 activates in the team's upkeep");
    resolve_stack(&mut runner);
    assert_eq!(zone(&runner, hammer), Zone::Hand);

    let (mut runner, hammer, index) = board(Phase::PreCombatMain);
    set_turn(&mut runner, P0);
    let result = activate(&mut runner, P1, hammer, index);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );

    let (mut runner, hammer, index) = board(Phase::Upkeep);
    opposing_turn_with_priority_to_team_a(&mut runner);
    let result = activate(&mut runner, P1, hammer, index);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );
}

#[test]
fn seedtime_is_castable_on_the_teams_turn() {
    let board = || {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        let spell = sc
            .add_spell_to_hand_from_oracle(P1, "Seedtime", true, SEEDTIME)
            .with_mana_cost(cost(&[ManaCostShard::Green], 1))
            .id();
        pool(&mut sc, P1, &[ManaType::Green, ManaType::Colorless]);
        (sc.build(), spell)
    };

    let (mut runner, spell) = board();
    set_turn(&mut runner, P0);
    cast(&mut runner, P1, spell).expect("P1 casts on the team's turn");
    assert!(on_stack_under(&runner, spell, P1));

    let (mut runner, spell) = board();
    opposing_turn_with_priority_to_team_a(&mut runner);
    let result = cast(&mut runner, P1, spell);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );
}

#[test]
fn necrologia_is_castable_in_the_teams_end_step() {
    let board = |phase: Phase| {
        let mut sc = two_headed_giant(phase);
        let spell = sc
            .add_spell_to_hand_from_oracle(P1, "Necrologia", true, NECROLOGIA)
            .with_mana_cost(cost(&[ManaCostShard::Black, ManaCostShard::Black], 3))
            .id();
        pool(
            &mut sc,
            P1,
            &[
                ManaType::Black,
                ManaType::Black,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        (sc.build(), spell)
    };

    let (mut runner, spell) = board(Phase::End);
    set_turn(&mut runner, P0);
    cast(&mut runner, P1, spell).expect("P1 casts in the team's end step");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseXValue { player, .. } if player == P1
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    apply(&mut runner, P1, GameAction::ChooseX { value: 1 }).expect("X = 1");
    assert!(on_stack_under(&runner, spell, P1));

    let (mut runner, spell) = board(Phase::PreCombatMain);
    set_turn(&mut runner, P0);
    let result = cast(&mut runner, P1, spell);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );

    let (mut runner, spell) = board(Phase::End);
    opposing_turn_with_priority_to_team_a(&mut runner);
    let result = cast(&mut runner, P1, spell);
    assert!(
        matches!(result, Err(EngineError::ActionNotAllowed(_))),
        "got {result:?}"
    );
}

#[test]
fn horned_loch_whale_enters_untapped_on_the_teams_turn() {
    for teams_turn in [true, false] {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        let whale = sc
            .add_creature_to_hand(P1, "Horned Loch-Whale", 6, 6)
            .from_oracle_text_with_keywords(&["Flash", "Ward"], HORNED_LOCH_WHALE)
            .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 4))
            .id();
        pool(
            &mut sc,
            P1,
            &[
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        let mut runner = sc.build();
        if teams_turn {
            set_turn(&mut runner, P0);
        } else {
            opposing_turn_with_priority_to_team_a(&mut runner);
        }
        cast(&mut runner, P1, whale).expect("flash creature");
        resolve_stack(&mut runner);
        assert_eq!(zone(&runner, whale), Zone::Battlefield);
        assert_eq!(runner.state().objects[&whale].tapped, !teams_turn);
    }
}

fn starting_town_in_hand(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
    sc.add_land_to_hand(player, "Starting Town")
        .with_subtypes(vec!["Town"])
        .from_oracle_text(STARTING_TOWN)
        .id()
}

fn play_land(runner: &mut GameRunner, player: PlayerId, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    apply(
        runner,
        player,
        GameAction::PlayLand {
            object_id: land,
            card_id,
        },
    )
    .expect("land play");
    assert_eq!(zone(runner, land), Zone::Battlefield);
}

#[test]
fn starting_town_counts_the_teams_turns() {
    for (team_turns, tapped) in [(3, false), (4, true)] {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        let town = starting_town_in_hand(&mut sc, P1);
        let mut runner = sc.build();
        set_turn(&mut runner, P0);
        runner.state_mut().players[0].turns_taken = team_turns;
        play_land(&mut runner, P1, town);
        assert_eq!(
            runner.state().objects[&town].tapped,
            tapped,
            "team turn {team_turns}"
        );
    }

    // Opposing turn: the turn gate fails whatever the count.
    let mut sc = two_headed_giant(Phase::PreCombatMain);
    let town = starting_town_in_hand(&mut sc, P1);
    let forest = sc.add_land_to_hand(P1, "Forest").id();
    let spiral = sc
        .add_spell_to_hand_from_oracle(P1, "Growth Spiral", true, GROWTH_SPIRAL)
        .with_mana_cost(cost(&[ManaCostShard::Green, ManaCostShard::Blue], 0))
        .id();
    sc.add_card_to_library_top(P1, "Drawn Card");
    pool(&mut sc, P1, &[ManaType::Green, ManaType::Blue]);
    let mut runner = sc.build();
    runner.state_mut().players[0].turns_taken = 1;
    opposing_turn_with_priority_to_team_a(&mut runner);
    cast(&mut runner, P1, spiral).expect("cast Growth Spiral");
    pass_until_prompt_or_empty(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P1
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    apply(
        &mut runner,
        P1,
        GameAction::DecideOptionalEffect { accept: true },
    )
    .expect("accept the land put");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { player, .. } if player == P1
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    apply(
        &mut runner,
        P1,
        GameAction::SelectCards { cards: vec![town] },
    )
    .expect("choose Starting Town");
    assert_settled(&runner);
    assert_eq!(zone(&runner, town), Zone::Battlefield);
    assert_eq!(zone(&runner, forest), Zone::Hand);
    assert!(runner.state().objects[&town].tapped);
}

/// CR 800.4i: the turns a departed member took still happened.
#[test]
fn starting_town_counts_a_departed_members_turns() {
    for (departed_turns, tapped) in [(3, true), (2, false)] {
        let mut sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
        sc.at_phase(Phase::PreCombatMain);
        let town = starting_town_in_hand(&mut sc, P3);
        let mut runner = sc.build();
        set_turn(&mut runner, P1);
        runner.state_mut().players[1].turns_taken = departed_turns;
        runner.state_mut().players[2].turns_taken = 1;
        apply(&mut runner, P1, GameAction::Concede { player_id: P1 }).expect("P1 concedes");
        assert_eq!(runner.state().active_player, P2);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P2 || player == P3
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        play_land(&mut runner, P3, town);
        assert_eq!(
            runner.state().objects[&town].tapped,
            tapped,
            "departed member took {departed_turns} turns"
        );
    }
}

#[test]
fn serra_avenger_counts_the_teams_turns() {
    for (team_turns, castable) in [(4, true), (3, false)] {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        let avenger = sc
            .add_creature_to_hand(P1, "Serra Avenger", 3, 3)
            .from_oracle_text_with_keywords(&["Flying", "Vigilance"], SERRA_AVENGER)
            .with_mana_cost(cost(&[ManaCostShard::White, ManaCostShard::White], 0))
            .id();
        pool(&mut sc, P1, &[ManaType::White, ManaType::White]);
        let mut runner = sc.build();
        set_turn(&mut runner, P0);
        runner.state_mut().players[0].turns_taken = team_turns;
        let result = cast(&mut runner, P1, avenger);
        if castable {
            result.expect("the team's fourth turn");
            assert!(on_stack_under(&runner, avenger, P1));
        } else {
            assert!(
                matches!(result, Err(EngineError::ActionNotAllowed(_))),
                "got {result:?}"
            );
        }
    }
}

#[test]
fn bloodletter_doubles_on_the_teams_turn() {
    for (teams_turn, lost) in [(true, 4), (false, 2)] {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        sc.add_creature(P1, "Bloodletter of Aclazotz", 2, 4)
            .from_oracle_text_with_keywords(&["Flying"], BLOODLETTER);
        let shock = sc
            .add_spell_to_hand_from_oracle(P1, "Shock", true, SHOCK)
            .with_mana_cost(cost(&[ManaCostShard::Red], 0))
            .id();
        pool(&mut sc, P1, &[ManaType::Red]);
        let mut runner = sc.build();
        if teams_turn {
            set_turn(&mut runner, P0);
        } else {
            opposing_turn_with_priority_to_team_a(&mut runner);
        }
        let before = team_life_total(runner.state(), P2);
        cast(&mut runner, P1, shock).expect("cast Shock");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { player, .. } if player == P1
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        apply(
            &mut runner,
            P1,
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P2)],
            },
        )
        .expect("target P2");
        resolve_stack(&mut runner);
        assert_eq!(before - team_life_total(runner.state(), P2), lost);
    }
}

#[test]
fn esix_replaces_tokens_on_the_teams_turn() {
    for teams_turn in [true, false] {
        let mut sc = two_headed_giant(Phase::PreCombatMain);
        sc.add_creature(P1, "Esix, Fractal Bloom", 4, 4)
            .from_oracle_text_with_keywords(&["Flying"], ESIX);
        let decoy = sc.add_creature(P1, "Decoy Ox", 5, 4).id();
        sc.add_creature(P2, "Wrong Ox", 2, 2);
        let alarm = sc
            .add_spell_to_hand_from_oracle(P1, "Raise the Alarm", true, RAISE_THE_ALARM)
            .with_mana_cost(cost(&[ManaCostShard::White], 1))
            .id();
        pool(&mut sc, P1, &[ManaType::White, ManaType::Colorless]);
        let mut runner = sc.build();
        if teams_turn {
            set_turn(&mut runner, P0);
        } else {
            opposing_turn_with_priority_to_team_a(&mut runner);
        }
        cast(&mut runner, P1, alarm).expect("cast Raise the Alarm");
        pass_until_prompt_or_empty(&mut runner);
        if teams_turn {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::ReplacementChoice { player, .. } if player == P1
                ),
                "got {:?}",
                runner.state().waiting_for
            );
            apply(&mut runner, P1, GameAction::ChooseReplacement { index: 0 })
                .expect("accept Esix");
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::CopyTargetChoice { player, .. } if player == P1
                ),
                "got {:?}",
                runner.state().waiting_for
            );
            apply(
                &mut runner,
                P1,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(decoy)),
                },
            )
            .expect("choose the copy source");
            pass_until_prompt_or_empty(&mut runner);
        }
        assert_settled(&runner);
        let tokens = |name: &str| {
            runner
                .state()
                .objects
                .values()
                .filter(|o| o.zone == Zone::Battlefield && o.is_token && o.name == name)
                .count()
        };
        let (copies, soldiers) = if teams_turn { (2, 0) } else { (0, 2) };
        assert_eq!(tokens("Decoy Ox"), copies);
        assert_eq!(tokens("Soldier Token"), soldiers);
    }
}
