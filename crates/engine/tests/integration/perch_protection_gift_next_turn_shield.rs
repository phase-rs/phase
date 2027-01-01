//! Perch Protection: "Create four 2/2 blue Bird creature tokens with flying. If the gift was
//! promised, all permanents you control phase out, and until your next turn, your life total
//! can't change and you gain protection from everything."
//!
//! CR 702.174g + CR 500.7: "Gift an extra turn" gives the chosen opponent an extra turn directly
//! after this one. CR 702.174k: the gift was promised when its cost was declared.
//! CR 702.26b + CR 502.1: the caster's permanents (the new Birds included) phase out and stay
//! phased out until the caster's own untap step. CR 611.2a: "until your next turn" heads the
//! conjunct it opens, so the life lock (CR 119.7 + CR 119.8) and protection from everything
//! (CR 702.16j) hold through every opponent turn and end as the caster's next turn begins.
//!
//! Every step goes through public `GameAction`s on the real printed cards from the fixture.

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::{
    player_has_cant_gain_life, player_has_cant_lose_life, player_has_protection_from_everything,
};
use engine::types::ability::{AdditionalCostOrigin, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

/// The answer to Perch Protection's gift prompt, by its `OptionalCostChoice` option index.
#[derive(Clone, Copy)]
enum Gift {
    Promised,
    Declined,
}

impl Gift {
    fn index(self) -> usize {
        match self {
            Gift::Promised => 0,
            Gift::Declined => 1,
        }
    }
}

struct Table {
    runner: GameRunner,
    perch: ObjectId,
    /// A vanilla creature P0 controls before the cast.
    p0_creature: ObjectId,
    /// A vanilla creature P1 controls.
    p1_creature: ObjectId,
    blood_tithes: Vec<ObjectId>,
    bolt: ObjectId,
}

/// P0 holds Perch Protection with six Plains and a 2/2; P1 holds three Blood Tithes and a
/// Lightning Bolt with four Swamps and a Mountain, and a 2/2 of its own.
fn table() -> Table {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..6 {
            scenario.add_card_to_library_top(player, "Filler");
        }
    }
    let perch = scenario.add_real_card(P0, "Perch Protection", Zone::Hand, db);
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let p0_creature = scenario.add_vanilla(P0, 2, 2);
    let blood_tithes = (0..3)
        .map(|_| scenario.add_real_card(P1, "Blood Tithe", Zone::Hand, db))
        .collect();
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }
    scenario.add_basic_land(P1, ManaColor::Red);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    Table {
        runner,
        perch,
        p0_creature,
        p1_creature,
        blood_tithes,
        bolt,
    }
}

/// Casts `spell` through the public pipeline, answering a gift prompt with `gift` (the sole
/// opponent, P1, is the recipient) and a target prompt with `target`, and passes priority until
/// the stack is empty. Returns whether the gift was offered.
fn cast(runner: &mut GameRunner, spell: ObjectId, gift: Gift, target: Option<TargetRef>) -> bool {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is castable");
    let mut gift_offered = false;
    for _ in 0..100 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalCostChoice { origin, .. } => {
                assert_eq!(*origin, AdditionalCostOrigin::Gift, "the gift prompt");
                gift_offered = true;
                GameAction::DecideOptionalCost {
                    index: gift.index(),
                }
            }
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![target.clone().expect("a declared target")],
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => return gift_offered,
            other => panic!("unexpected prompt while casting: {other:?}"),
        };
        runner.act(action).expect("the cast advances");
    }
    panic!("the spell never resolved");
}

/// Production priority passing to `expected`'s precombat main on a later turn. Nobody attacks.
fn next_turn(runner: &mut GameRunner, expected: PlayerId) {
    let from = runner.state().turn_number;
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number > from
            && state.active_player == expected
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            other => panic!("next_turn: unexpected {:?}", other.variant_name()),
        }
    }
    panic!("{expected:?}'s turn never arrived");
}

fn birds(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .filter(|obj| {
            obj.zone == Zone::Battlefield && obj.controller == P0 && obj.name == "Bird Token"
        })
        .map(|obj| obj.id)
        .collect()
}

fn p0_permanents(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.zone == Zone::Battlefield && obj.controller == P0)
        .map(|obj| obj.id)
        .collect()
}

fn shielded(runner: &GameRunner) -> bool {
    let state = runner.state();
    player_has_cant_gain_life(state, P0)
        && player_has_cant_lose_life(state, P0)
        && player_has_protection_from_everything(state, P0)
}

fn unshielded(runner: &GameRunner) -> bool {
    let state = runner.state();
    !player_has_cant_gain_life(state, P0)
        && !player_has_cant_lose_life(state, P0)
        && !player_has_protection_from_everything(state, P0)
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

/// P1 casts Blood Tithe ("Each opponent loses 3 life. You gain life equal to the life lost this
/// way.") and the life totals move by (P0, P1).
fn blood_tithe_moves_life_by(runner: &mut GameRunner, tithe: ObjectId, expected: (i32, i32)) {
    let before = (life(runner, P0), life(runner, P1));
    cast(runner, tithe, Gift::Declined, None);
    assert_eq!(
        runner.state().objects[&tithe].zone,
        Zone::Graveyard,
        "reach guard: Blood Tithe resolved"
    );
    assert_eq!(
        (life(runner, P0) - before.0, life(runner, P1) - before.1),
        expected
    );
}

/// Casts Perch Protection with the gift promised to P1 and checks the resolution.
fn cast_perch_with_the_gift(table: &mut Table) {
    cast(&mut table.runner, table.perch, Gift::Promised, None);
    let runner = &table.runner;
    assert_eq!(runner.state().objects[&table.perch].zone, Zone::Exile);
    let birds = birds(runner);
    assert_eq!(birds.len(), 4, "four Birds are created");
    // CR 702.26b: every permanent P0 controls — the new Birds, the 2/2 and the Plains — phases
    // out. P1's permanents do not.
    let p0_permanents = p0_permanents(runner);
    assert!(p0_permanents.contains(&table.p0_creature));
    assert_eq!(p0_permanents.len(), 4 + 1 + 6);
    for id in &p0_permanents {
        assert!(
            runner.state().objects[id].is_phased_out(),
            "{id:?} phased out"
        );
    }
    assert!(!runner.state().objects[&table.p1_creature].is_phased_out());
    assert!(shielded(runner), "the shield is up after the cast");
    assert_eq!(runner.state().extra_turns.len(), 1, "the gifted extra turn");
}

/// CR 702.174g + CR 611.2a + CR 502.1: with the gift promised, P0's permanents phase out and
/// P0's life total can't change and P0 has protection from everything through both of P1's
/// turns — the gifted extra turn and P1's regular turn.
#[test]
fn promised_gift_phases_out_and_shields_until_the_casters_next_turn() {
    let mut table = table();
    cast_perch_with_the_gift(&mut table);
    let runner = &mut table.runner;

    // P1's extra turn.
    next_turn(runner, P1);
    let extra_turn = runner.state().turn_number;
    assert!(
        runner.state().extra_turns.is_empty(),
        "the extra turn is under way"
    );
    // CR 502.1: P1's untap step phases nothing of P0's back in.
    assert!(p0_permanents(runner)
        .iter()
        .all(|id| runner.state().objects[id].is_phased_out()));
    assert!(shielded(runner), "the shield holds in P1's extra turn");

    // CR 702.16j: P0 has protection from everything, so P1's Lightning Bolt can't target P0.
    let bolt = table.bolt;
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Lightning Bolt is castable");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "Lightning Bolt asks for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    let legal = &target_slots[0].legal_targets;
    assert!(
        legal.contains(&TargetRef::Player(P1)),
        "reach guard: P1 is a legal target"
    );
    assert!(
        !legal.contains(&TargetRef::Player(P0)),
        "P0 can't be targeted: {legal:?}"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("the cast is cancelled");
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);

    // CR 119.8: P0 can't lose life, so Blood Tithe takes none, and P1 gains life equal to the
    // life lost this way: 0.
    blood_tithe_moves_life_by(runner, table.blood_tithes[0], (0, 0));

    // P1's regular turn.
    next_turn(runner, P1);
    assert!(runner.state().turn_number > extra_turn);
    assert!(p0_permanents(runner)
        .iter()
        .all(|id| runner.state().objects[id].is_phased_out()));
    assert!(shielded(runner), "the shield holds in P1's regular turn");
    blood_tithe_moves_life_by(runner, table.blood_tithes[1], (0, 0));
}

/// CR 611.2a + CR 502.1: the shield ends and P0's permanents phase in during P0's next untap
/// step; on P1's following turn Blood Tithe drains P0 again.
#[test]
fn the_shield_lapses_on_the_casters_next_turn() {
    let mut table = table();
    cast_perch_with_the_gift(&mut table);
    let runner = &mut table.runner;
    next_turn(runner, P1);
    assert!(
        shielded(runner),
        "reach guard: the shield is up in P1's extra turn"
    );
    next_turn(runner, P1);
    next_turn(runner, P0);

    assert!(unshielded(runner), "the shield is down on P0's next turn");
    let p0_permanents = p0_permanents(runner);
    assert_eq!(p0_permanents.len(), 4 + 1 + 6);
    assert!(p0_permanents
        .iter()
        .all(|id| !runner.state().objects[id].is_phased_out()));
    assert_eq!(birds(runner).len(), 4, "the Birds phased back in");

    next_turn(runner, P1);
    blood_tithe_moves_life_by(runner, table.blood_tithes[2], (-3, 3));
}

/// Without the gift only the Birds are created: nothing phases out, there is no shield and no
/// extra turn.
#[test]
fn without_the_gift_only_the_birds_are_created() {
    let mut table = table();
    assert!(
        cast(&mut table.runner, table.perch, Gift::Declined, None),
        "reach guard: the gift was offered"
    );
    let runner = &table.runner;
    assert_eq!(runner.state().objects[&table.perch].zone, Zone::Exile);
    assert_eq!(
        birds(runner).len(),
        4,
        "reach guard: four Birds are created"
    );
    assert!(p0_permanents(runner)
        .iter()
        .all(|id| !runner.state().objects[id].is_phased_out()));
    assert!(unshielded(runner));
    assert!(runner.state().extra_turns.is_empty());
}
