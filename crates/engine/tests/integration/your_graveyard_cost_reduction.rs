//! phase-rs/phase#12860: "Spells you cast from your graveyard cost {N} less to
//! cast." reduces only casts from the caster's own graveyard.
//!
//! CR 109.5: "your" on a static ability is its source's current controller.
//! CR 404.1 + CR 400.3: a card in a graveyard is in its owner's graveyard.
//! CR 601.2f: the reduction applies while the total cost is determined.
//!
//! Every priced cast funds the pool with the unreduced cost, so the mana left
//! over is the discount that applied.

use engine::ai_support::legal_actions;
use engine::game::casting::{
    can_cast_object_now, display_spell_cost, spell_objects_available_to_cast,
};
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// A permanent whose static changes what casting costs.
#[derive(Clone, Copy)]
struct Modifier {
    name: &'static str,
    oracle: &'static str,
    /// The generic mana it takes off a spell it covers.
    discount: u32,
}

const LAMIA: Modifier = Modifier {
    name: "Gravebreaker Lamia",
    oracle: "Lifelink\nWhen this creature enters, search your library for a card, put it into your graveyard, then shuffle.\nSpells you cast from your graveyard cost {1} less to cast.",
    discount: 1,
};

const GEIST: Modifier = Modifier {
    name: "Patrician Geist",
    oracle: "Flying\nOther Spirits you control get +1/+1.\nSpells you cast from your graveyard cost {1} less to cast.",
    discount: 1,
};

const GOBLIN: Modifier = Modifier {
    name: "Green Goblin",
    oracle: "Flying, menace\nSpells you cast from your graveyard cost {2} less to cast.\nGoblin Formula — Each nonland card in your graveyard has mayhem. The mayhem cost is equal to its mana cost. (You may cast a card from your graveyard for its mayhem cost if you discarded it this turn. Timing rules still apply.)",
    discount: 2,
};

const AURLOCK: Modifier = Modifier {
    name: "Doc Aurlock, Grizzled Genius",
    oracle: "Spells you cast from your graveyard or from exile cost {2} less to cast.\nPlotting cards from your hand costs {2} less.",
    discount: 2,
};

const EMET_SELCH: Modifier = Modifier {
    name: "Emet-Selch of the Third Seat",
    oracle: "Spells you cast from your graveyard cost {2} less to cast.\nWhenever one or more opponents lose life, you may cast target instant or sorcery card from your graveyard. If that spell would be put into your graveyard, exile it instead. Do this only once each turn.",
    discount: 2,
};

const INTERRUPTER: &str = "Flash\nFlying\nWhen this creature enters, exile target spell. It becomes plotted. (Its owner may cast it as a sorcery on a later turn without paying its mana cost.)\nSpells your opponents cast from graveyards or from exile cost {2} more to cast.";

const WHISPERSTEEL_DAGGER: &str = "Equipped creature gets +2/+0.\nWhenever equipped creature deals combat damage to a player, you may cast a creature spell from that player's graveyard this turn, and you may spend mana as though it were mana of any color to cast that spell.\nEquip {3}";

const REDUCERS: [Modifier; 4] = [LAMIA, GEIST, GOBLIN, AURLOCK];

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

fn add_modifier(scenario: &mut GameScenario, player: PlayerId, modifier: Modifier) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, modifier.name, 2, 2, modifier.oracle)
        .id()
}

fn add_card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("load printed cards");
    scenario.add_real_card(player, name, zone, db)
}

/// Replaces `player`'s pool with one unit of each of `colors`.
fn set_pool(runner: &mut GameRunner, player: PlayerId, colors: &[ManaType]) {
    let pool = &mut runner.state_mut().players[usize::from(player.0)].mana_pool;
    pool.clear();
    for color in colors {
        pool.add(ManaUnit::new(*color, ObjectId(0), false, vec![]));
    }
}

/// Prices `spell`, then casts it from a pool holding `full`, the unreduced
/// cost, and checks that exactly `full - expected` is left.
fn cast_and_pay(
    runner: &mut GameRunner,
    player: PlayerId,
    spell: ObjectId,
    full: &[ManaType],
    expected: &ManaCost,
    context: &str,
) {
    set_pool(runner, player, full);
    assert_eq!(
        display_spell_cost(runner.state(), player, spell).as_ref(),
        Some(expected),
        "{context}: displayed cost"
    );
    runner.cast(spell).resolve();
    assert_eq!(
        runner.state().players[usize::from(player.0)]
            .mana_pool
            .total(),
        full.len() - expected.mana_value() as usize,
        "{context}: mana left over"
    );
}

const TWICE_FLASHBACK: [ManaType; 3] = [ManaType::Blue; 3];
const TWICE_HAND: [ManaType; 2] = [ManaType::Blue; 2];
const GIANT: [ManaType; 4] = [ManaType::Red; 4];

/// Think Twice's flashback cost, {2}{U}, less `discount`.
fn flashback_less(discount: u32) -> ManaCost {
    cost(vec![ManaCostShard::Blue], 2 - discount)
}

/// Hill Giant's printed cost.
fn giant_cost() -> ManaCost {
    cost(vec![ManaCostShard::Red], 3)
}

struct Board {
    scenario: GameScenario,
    attacker: ObjectId,
    dagger: ObjectId,
    /// P1's Hill Giant, in P1's graveyard.
    giant: ObjectId,
}

/// Three players, P0 to act, with a Whispersteel Dagger holder for P0.
fn dagger_board() -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Attacker", 1, 1).id();
    let dagger = scenario
        .add_artifact_from_oracle(P0, "Whispersteel Dagger", WHISPERSTEEL_DAGGER)
        .with_subtypes(vec!["Equipment"])
        .id();
    let giant = add_card(&mut scenario, P1, "Hill Giant", Zone::Graveyard);
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Library Card");
    }
    Board {
        scenario,
        attacker,
        dagger,
        giant,
    }
}

/// Attacks P1 with the Dagger holder and stops in P0's postcombat main phase,
/// where P1's Hill Giant is castable through the Dagger.
fn strike(runner: &mut GameRunner, attacker: ObjectId, giant: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare attackers");
    // An untapped creature of P1's opens a block declaration.
    for _ in 0..6 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        if runner.state().phase != Phase::DeclareAttackers {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).expect("declare no blockers");
    }
    runner.combat_damage();
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain, "reach: phase");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "reach: P0 has priority"
    );
    assert!(
        spell_objects_available_to_cast(runner.state(), P0).contains(&giant),
        "reach: the Dagger lets P0 cast P1's Hill Giant"
    );
}

fn built_and_struck(board: Board) -> (GameRunner, ObjectId) {
    let Board {
        scenario,
        attacker,
        dagger,
        giant,
    } = board;
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), dagger, attacker);
    strike(&mut runner, attacker, giant);
    (runner, giant)
}

/// R1: the caster's own graveyard is reduced.
#[test]
fn own_graveyard_cast_is_reduced() {
    for reducer in REDUCERS {
        let mut board = dagger_board();
        add_modifier(&mut board.scenario, P0, reducer);
        let twice = add_card(&mut board.scenario, P0, "Think Twice", Zone::Graveyard);
        let (mut runner, _) = built_and_struck(board);
        cast_and_pay(
            &mut runner,
            P0,
            twice,
            &TWICE_FLASHBACK,
            &flashback_less(reducer.discount),
            reducer.name,
        );
    }
}

/// R2: a cast from an opponent's graveyard costs full price.
#[test]
fn opponents_graveyard_cast_costs_full_price() {
    for reducer in REDUCERS {
        let mut board = dagger_board();
        add_modifier(&mut board.scenario, P0, reducer);
        let (mut runner, giant) = built_and_struck(board);
        cast_and_pay(&mut runner, P0, giant, &GIANT, &giant_cost(), reducer.name);
        assert_eq!(runner.state().objects[&giant].zone, Zone::Battlefield);
    }
}

/// R2b: castability agrees with the price.
#[test]
fn opponents_graveyard_cast_needs_the_full_cost() {
    let offered = |runner: &GameRunner, spell: ObjectId| {
        legal_actions(runner.state()).iter().any(|action| {
            matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell)
        })
    };
    for reducer in REDUCERS {
        let mut board = dagger_board();
        add_modifier(&mut board.scenario, P0, reducer);
        let (mut runner, giant) = built_and_struck(board);

        set_pool(&mut runner, P0, &GIANT);
        assert!(
            can_cast_object_now(runner.state(), P0, giant),
            "{}: reach: castable with the full cost",
            reducer.name
        );
        assert!(offered(&runner, giant), "{}: reach: offered", reducer.name);

        set_pool(&mut runner, P0, &GIANT[1..]);
        assert!(
            !can_cast_object_now(runner.state(), P0, giant),
            "{}: one mana short",
            reducer.name
        );
        assert!(
            !offered(&runner, giant),
            "{}: no cast is offered one mana short",
            reducer.name
        );
    }
}

/// R2c: Emet-Selch, an opponent's graveyard. The combat damage triggers him,
/// but P0 has no instant or sorcery card to target (CR 603.3d).
#[test]
fn emet_selch_does_not_reduce_an_opponents_graveyard_cast() {
    let mut board = dagger_board();
    add_modifier(&mut board.scenario, P0, EMET_SELCH);
    let (mut runner, giant) = built_and_struck(board);
    cast_and_pay(&mut runner, P0, giant, &GIANT, &giant_cost(), "Emet-Selch");
}

/// R2c: Emet-Selch, the caster's own graveyard.
#[test]
fn emet_selch_reduces_an_own_graveyard_cast() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    add_modifier(&mut scenario, P0, EMET_SELCH);
    let twice = add_card(&mut scenario, P0, "Think Twice", Zone::Graveyard);
    scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();
    cast_and_pay(
        &mut runner,
        P0,
        twice,
        &TWICE_FLASHBACK,
        &flashback_less(2),
        "Emet-Selch",
    );
}

/// R3: a cast from hand is not reduced.
#[test]
fn hand_cast_is_not_reduced() {
    for reducer in REDUCERS.into_iter().chain([EMET_SELCH]) {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        add_modifier(&mut scenario, P0, reducer);
        let twice = add_card(&mut scenario, P0, "Think Twice", Zone::Hand);
        scenario.add_card_to_library_top(P0, "Library Card");
        let mut runner = scenario.build();
        cast_and_pay(
            &mut runner,
            P0,
            twice,
            &TWICE_HAND,
            &cost(vec![ManaCostShard::Blue], 1),
            reducer.name,
        );
    }
}

/// R4: "your" follows the static source's current controller (CR 109.5).
#[test]
fn stolen_lamia_reduces_its_new_controllers_graveyard() {
    let mut board = dagger_board();
    let lamia = add_modifier(&mut board.scenario, P1, LAMIA);
    let treason = add_card(&mut board.scenario, P0, "Act of Treason", Zone::Hand);
    let twice = add_card(&mut board.scenario, P0, "Think Twice", Zone::Graveyard);
    let Board {
        scenario,
        attacker,
        dagger,
        giant,
    } = board;
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), dagger, attacker);
    set_pool(&mut runner, P0, &[ManaType::Red; 3]);
    runner.cast(treason).target_object(lamia).resolve();
    assert_eq!(
        runner.state().objects[&lamia].controller,
        P0,
        "reach: P0 took the Lamia"
    );
    strike(&mut runner, attacker, giant);

    cast_and_pay(
        &mut runner,
        P0,
        twice,
        &TWICE_FLASHBACK,
        &flashback_less(1),
        "stolen Lamia, own graveyard",
    );
    cast_and_pay(
        &mut runner,
        P0,
        giant,
        &GIANT,
        &giant_cost(),
        "stolen Lamia, P1's graveyard",
    );
}

/// R5: the exile half of Doc Aurlock's reduction ignores who owns the card.
#[test]
fn aurlock_reduces_an_opponents_card_cast_from_exile() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    add_modifier(&mut scenario, P0, AURLOCK);
    let daredevil = add_card(&mut scenario, P0, "Dire Fleet Daredevil", Zone::Hand);
    let divination = add_card(&mut scenario, P1, "Divination", Zone::Graveyard);
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Library Card");
    }
    let mut runner = scenario.build();
    set_pool(&mut runner, P0, &[ManaType::Colorless, ManaType::Red]);
    runner.cast(daredevil).commit();
    runner.advance_until_stack_empty();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Object(divination)),
            })
            .expect("target P1's Divination");
        runner.advance_until_stack_empty();
    }
    assert_eq!(
        runner.state().objects[&divination].zone,
        Zone::Exile,
        "reach: Daredevil exiled P1's Divination"
    );
    let hand = runner.state().players[0].hand.len();
    cast_and_pay(
        &mut runner,
        P0,
        divination,
        &[ManaType::Blue; 3],
        &cost(vec![ManaCostShard::Blue], 0),
        "Doc Aurlock, exile",
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand + 2,
        "Divination resolved"
    );
}

/// R6: a tax that names no owner still applies to every graveyard.
#[test]
fn interrupter_taxes_any_graveyard() {
    let mut board = dagger_board();
    board
        .scenario
        .add_creature_from_oracle(P1, "Aven Interrupter", 2, 2, INTERRUPTER);
    let twice = add_card(&mut board.scenario, P0, "Think Twice", Zone::Graveyard);
    let (mut runner, giant) = built_and_struck(board);
    cast_and_pay(
        &mut runner,
        P0,
        twice,
        &[ManaType::Blue; 5],
        &cost(vec![ManaCostShard::Blue], 4),
        "Aven Interrupter, own graveyard",
    );
    cast_and_pay(
        &mut runner,
        P0,
        giant,
        &[ManaType::Red; 6],
        &cost(vec![ManaCostShard::Red], 5),
        "Aven Interrupter, P1's graveyard",
    );
}

/// R7: in a shared graveyard (Dandân) every card is in the caster's graveyard,
/// whoever owns it.
#[test]
fn shared_graveyard_cast_is_reduced() {
    for reducer in [AURLOCK, EMET_SELCH] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 11);
        scenario.at_phase(Phase::PreCombatMain);
        add_modifier(&mut scenario, P1, reducer);
        let twice = add_card(&mut scenario, P0, "Think Twice", Zone::Graveyard);
        scenario.add_card_to_library_top(P0, "Library Card");
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        assert_eq!(state.objects[&twice].owner, P0, "reach: P0 owns the card");
        cast_and_pay(
            &mut runner,
            P1,
            twice,
            &TWICE_FLASHBACK,
            &flashback_less(2),
            reducer.name,
        );
    }
}
