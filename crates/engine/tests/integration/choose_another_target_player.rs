//! CR 115.1d + CR 603.3d + CR 608.2c: The Lord of Pain's "Whenever a player casts their
//! first spell each turn, choose another target player. The Lord of Pain deals
//! damage equal to that spell's mana value to the chosen player." targets a
//! player other than the caster — per the card's 2024-09-20 ruling, never
//! "a player other than you" — and deals the damage to that target
//! (CR 608.2c: "the chosen player" names this ability's own choice).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::ability::{Effect, PlayerFilter, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

/// The Lord of Pain (Oracle text verified against MTGJSON).
const THE_LORD_OF_PAIN: &str = "Menace\nYour opponents can't gain life.\nWhenever a player casts their first spell each turn, choose another target player. The Lord of Pain deals damage equal to that spell's mana value to the chosen player.";

/// Cruel Entertainment (Oracle text verified against MTGJSON).
const CRUEL_ENTERTAINMENT: &str = "Choose target player and another target player. The first player controls the second player during the second player's next turn, and the second player controls the first player during the first player's next turn.";

/// Saskia the Unyielding (Oracle text verified against MTGJSON).
const SASKIA_THE_UNYIELDING: &str = "Vigilance, haste\nAs Saskia enters, choose a player.\nWhenever a creature you control deals combat damage to a player, it deals that much damage to the chosen player.";

/// Stuffy Doll (Oracle text verified against MTGJSON).
const STUFFY_DOLL: &str = "Indestructible\nAs this creature enters, choose a player.\nWhenever this creature is dealt damage, it deals that much damage to the chosen player.\n{T}: This creature deals 1 damage to itself.";

struct Board {
    runner: GameRunner,
    creatures: Vec<ObjectId>,
}

/// `players` seats; seat 0 controls The Lord of Pain, every other seat a 2/2.
fn board(players: u8) -> (GameScenario, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(players, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let lord = scenario
        .add_creature_from_oracle(P0, "The Lord of Pain", 5, 5, THE_LORD_OF_PAIN)
        .id();
    let mut creatures = vec![lord];
    for seat in 1..players {
        creatures.push(scenario.add_vanilla(PlayerId(seat), 2, 2));
    }
    (scenario, creatures)
}

/// Textless filler spell with mana cost `cost` in `caster`'s hand.
fn spell_in_hand(
    scenario: &mut GameScenario,
    caster: PlayerId,
    is_instant: bool,
    cost: ManaCost,
) -> ObjectId {
    scenario
        .add_spell_to_hand(caster, "Filler Spell", is_instant)
        .with_mana_cost(cost)
        .id()
}

fn make_active(runner: &mut GameRunner, caster: PlayerId) {
    let state = runner.state_mut();
    state.active_player = caster;
    state.priority_player = caster;
    state.waiting_for = WaitingFor::Priority { player: caster };
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, color: ManaType, count: usize) {
    for _ in 0..count {
        runner.state_mut().players[player.0 as usize]
            .mana_pool
            .add(ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

/// `caster` casts `spell` (its mana already in the pool) through the public
/// action path, announcing `x` when the engine asks for it.
fn cast(runner: &mut GameRunner, spell: ObjectId, x: Option<u32>) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is cast");
    if let Some(value) = x {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseXValue { .. }
        ));
        runner
            .act(GameAction::ChooseX { value })
            .expect("X is announced");
    }
}

/// `caster` casts a textless {4} sorcery as its first spell of the turn.
fn cast_first_spell(players: u8, caster: PlayerId) -> Board {
    let (mut scenario, creatures) = board(players);
    let spell = spell_in_hand(&mut scenario, caster, false, ManaCost::generic(4));
    let mut runner = scenario.build();
    make_active(&mut runner, caster);
    add_mana(&mut runner, caster, ManaType::Colorless, 4);
    cast(&mut runner, spell, None);
    Board { runner, creatures }
}

/// The trigger's target prompt: who announces it and the legal targets.
fn trigger_target_prompt(runner: &GameRunner) -> (PlayerId, Vec<TargetRef>) {
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            let mut targets = target_slots[selection.current_slot].legal_targets.clone();
            targets.sort_by_key(|t| format!("{t:?}"));
            (*player, targets)
        }
        other => panic!("expected the trigger's target choice, got {other:?}"),
    }
}

/// With exactly one legal target the engine announces it without a prompt
/// (CR 603.3d: targets are chosen as the trigger is put on the stack); read
/// them from The Lord of Pain's trigger there.
fn auto_chosen_trigger_targets(board: &Board) -> Vec<TargetRef> {
    lord_trigger_targets(&board.runner, board.creatures[0])
}

fn lord_trigger_targets(runner: &GameRunner, lord: ObjectId) -> Vec<TargetRef> {
    runner
        .state()
        .stack
        .iter()
        .find_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility { ability, .. } if entry.source_id == lord => {
                Some(ability.targets.clone())
            }
            _ => None,
        })
        .expect("The Lord of Pain's trigger is on the stack")
}

fn resolve_all(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn choose_and_resolve(runner: &mut GameRunner, target: PlayerId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(target)),
        })
        .expect("a legal target");
    resolve_all(runner);
}

fn lives(runner: &GameRunner) -> Vec<i32> {
    runner.state().players.iter().map(|p| p.life).collect()
}

fn no_creature_damaged(board: &Board) {
    for creature in &board.creatures {
        assert_eq!(board.runner.state().objects[creature].damage_marked, 0);
    }
}

#[test]
fn controller_casting_excludes_the_controller() {
    let mut board = cast_first_spell(3, P0);
    assert_eq!(
        trigger_target_prompt(&board.runner),
        (P0, vec![TargetRef::Player(P1), TargetRef::Player(P2)]),
        "only the players other than the caster; no creature"
    );
    choose_and_resolve(&mut board.runner, P2);
    assert_eq!(lives(&board.runner), vec![20, 20, 16]);
    no_creature_damaged(&board);
}

#[test]
fn an_opponent_casting_excludes_the_caster_not_the_controller() {
    let mut board = cast_first_spell(3, P1);
    assert_eq!(
        trigger_target_prompt(&board.runner),
        (P0, vec![TargetRef::Player(P0), TargetRef::Player(P2)]),
        "the caster (seat 1) is excluded; the Lord's controller may be chosen"
    );
    choose_and_resolve(&mut board.runner, P2);
    assert_eq!(lives(&board.runner), vec![20, 20, 16]);
    no_creature_damaged(&board);

    let mut board = cast_first_spell(3, P1);
    choose_and_resolve(&mut board.runner, P0);
    assert_eq!(lives(&board.runner), vec![16, 20, 20]);
    no_creature_damaged(&board);
}

#[test]
fn two_player_controller_casting_targets_the_opponent() {
    let mut board = cast_first_spell(2, P0);
    assert_eq!(
        auto_chosen_trigger_targets(&board),
        vec![TargetRef::Player(P1)]
    );
    resolve_all(&mut board.runner);
    assert_eq!(lives(&board.runner), vec![20, 16]);
    no_creature_damaged(&board);
}

#[test]
fn two_player_opponent_casting_makes_the_controller_target_themselves() {
    // Ruling 2024-09-20: "if it's just you and one other player in the game,
    // you'll have to target yourself when that player casts their first spell".
    let mut board = cast_first_spell(2, P1);
    assert_eq!(
        auto_chosen_trigger_targets(&board),
        vec![TargetRef::Player(P0)]
    );
    resolve_all(&mut board.runner);
    assert_eq!(lives(&board.runner), vec![16, 20]);
    no_creature_damaged(&board);
}

#[test]
fn an_x_spell_deals_damage_equal_to_its_mana_value_with_x() {
    // Ruling 2024-09-20: "If a spell has {X} in its mana cost, use the value
    // chosen for X when determining that spell's mana value." (CR 202.3e)
    let (mut scenario, creatures) = board(2);
    let spell = spell_in_hand(
        &mut scenario,
        P1,
        false,
        ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        },
    );
    let mut runner = scenario.build();
    make_active(&mut runner, P1);
    add_mana(&mut runner, P1, ManaType::Colorless, 3);
    add_mana(&mut runner, P1, ManaType::Red, 1);
    cast(&mut runner, spell, Some(3));
    assert_eq!(
        lord_trigger_targets(&runner, creatures[0]),
        vec![TargetRef::Player(P0)]
    );
    resolve_all(&mut runner);
    assert_eq!(lives(&runner), vec![16, 20]);
}

#[test]
fn each_stacked_trigger_excludes_its_own_caster_and_reads_its_own_spell() {
    // P1's first spell triggers The Lord of Pain (excludes P1); P2 responds
    // with its own first spell, triggering it again (excludes P2). Each trigger
    // keeps its own event through targeting and its resolution recheck
    // (CR 608.2b), and deals its own spell's mana value.
    let (mut scenario, creatures) = board(3);
    let sorcery = spell_in_hand(&mut scenario, P1, false, ManaCost::generic(4));
    let instant = spell_in_hand(&mut scenario, P2, true, ManaCost::generic(2));
    let mut runner = scenario.build();
    make_active(&mut runner, P1);
    add_mana(&mut runner, P1, ManaType::Colorless, 4);
    add_mana(&mut runner, P2, ManaType::Colorless, 2);

    cast(&mut runner, sorcery, None);
    assert_eq!(
        trigger_target_prompt(&runner),
        (P0, vec![TargetRef::Player(P0), TargetRef::Player(P2)])
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("a legal target");

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    );
    cast(&mut runner, instant, None);
    assert_eq!(
        trigger_target_prompt(&runner),
        (P0, vec![TargetRef::Player(P0), TargetRef::Player(P1)])
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("a legal target");

    resolve_all(&mut runner);
    assert_eq!(lives(&runner), vec![20, 18, 16]);
    for creature in &creatures {
        assert_eq!(runner.state().objects[creature].damage_marked, 0);
    }
}

fn excludes_triggering_player() -> TargetFilter {
    TargetFilter::PlayerMatching {
        player: Box::new(PlayerFilter::AllExcept {
            exclude: Box::new(PlayerFilter::TriggeringPlayer),
            relation: engine::types::ability::PlayerRelation::All,
        }),
    }
}

#[test]
fn another_target_player_in_a_spell_is_not_the_triggering_player() {
    // Cruel Entertainment and Cultural Exchange are the printed "choose"
    // clauses outside The Lord of Pain that contain "another target player".
    // Neither is in a trigger, and "another" is relative to an earlier target,
    // so the triggering-player reading must not claim them.
    let parsed = parse_oracle_text(
        CRUEL_ENTERTAINMENT,
        "Cruel Entertainment",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    // Reach guard: the spell ability exists and its "choose" head was parsed.
    let spell = parsed
        .abilities
        .first()
        .unwrap_or_else(|| panic!("the spell ability parses: {parsed:?}"));
    assert!(
        !matches!(&*spell.effect, Effect::Unimplemented { .. }),
        "{spell:?}"
    );
    let json = serde_json::to_string(spell).unwrap();
    let excluded = serde_json::to_string(&excludes_triggering_player()).unwrap();
    assert!(!json.contains(&excluded), "{json}");
}

#[test]
fn the_chosen_player_of_a_separate_ability_stays_the_linked_choice() {
    // CR 607.2d: "the chosen player" in Stuffy Doll's and Saskia the
    // Unyielding's damage triggers is linked to their "As ~ enters, choose a
    // player" ability, not to a target — even though Saskia's trigger event
    // names a player.
    for (oracle, name, types) in [
        (STUFFY_DOLL, "Stuffy Doll", vec!["Artifact", "Creature"]),
        (
            SASKIA_THE_UNYIELDING,
            "Saskia the Unyielding",
            vec!["Legendary", "Creature"],
        ),
    ] {
        let types: Vec<String> = types.into_iter().map(String::from).collect();
        let parsed = parse_oracle_text(oracle, name, &[], &types, &[]);
        let damage = parsed
            .triggers
            .iter()
            .filter_map(|trigger| trigger.execute.as_ref())
            .find_map(|execute| match &*execute.effect {
                Effect::DealDamage { target, .. } => Some(target.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}'s damage trigger deals damage"));
        assert_eq!(damage, TargetFilter::SourceChosenPlayer, "{name}");
    }
}
