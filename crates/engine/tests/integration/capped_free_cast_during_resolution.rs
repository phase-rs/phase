//! CR 608.2g: a free cast capped by mana value ("you may cast it without
//! paying its mana cost if its mana value is N or less") happens while the
//! ability resolves, so the instructions after it see whether it was cast.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const RYAN: &str = "Whenever Ryan attacks, exile cards from the top of your library until you exile a nonland card. You may cast the exiled card without paying its mana cost if it's a spell with mana value less than or equal to Ryan's power. Put the exiled cards not cast this way on the bottom of your library in a random order.";

/// Ryan Sinclair (2/2) attacks over a library of an unreached card, the hit
/// (`hit_generic` + {W}) and a land the loop exiles first.
fn ryan_attacks(hit_generic: u32) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ryan = scenario
        .add_creature_from_oracle(P0, "Ryan Sinclair", 2, 2, RYAN)
        .id();
    let unreached = scenario.add_land_to_library_top(P0, "Unreached Land").id();
    let hit = scenario
        .add_spell_to_library_top(P0, "Revitalize", true)
        .with_mana_cost(ManaCost::Cost {
            generic: hit_generic,
            shards: vec![ManaCostShard::White],
        })
        .from_oracle_text("You gain 3 life. Draw a card.")
        .id();
    let miss = scenario.add_land_to_library_top(P0, "Miss Land").id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(ryan, AttackTarget::Player(P1))])
        .expect("Ryan attacks");
    runner.advance_until_stack_empty();
    (runner, unreached, hit, miss)
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[0].library.iter().copied().collect()
}

/// CR 608.2g + CR 608.2c: accepting casts the hit (mana value 2, Ryan's power
/// 2) while the trigger resolves, before the cleanup, so only the miss goes to
/// the bottom.
#[test]
fn ryan_sinclair_casts_an_accepted_hit_before_the_cleanup() {
    let (mut runner, unreached, hit, miss) = ryan_attacks(1);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected the cast offer, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Ryan's cast");
    assert_eq!(
        runner.state().objects[&hit].zone,
        Zone::Stack,
        "the accepted hit is cast during the trigger's resolution"
    );
    assert!(
        runner.state().objects[&hit].casting_permissions.is_empty(),
        "no standing permission is left behind"
    );
    assert_eq!(library(&runner), vec![unreached, miss]);
}

/// CR 608.2c: declining leaves the hit uncast, so it goes to the bottom with
/// the miss.
#[test]
fn ryan_sinclair_bottoms_a_declined_hit() {
    let (mut runner, unreached, hit, miss) = ryan_attacks(1);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline Ryan's cast");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let library = library(&runner);
    assert_eq!(library.first(), Some(&unreached));
    let mut bottom = library[1..].to_vec();
    bottom.sort_unstable();
    let mut expected = vec![hit, miss];
    expected.sort_unstable();
    assert_eq!(bottom, expected);
}

/// CR 601.3: a hit over Ryan's power (mana value 3) can't be cast this way,
/// and it goes to the bottom with the miss.
#[test]
fn ryan_sinclair_cannot_cast_a_hit_over_its_power() {
    let (mut runner, unreached, hit, miss) = ryan_attacks(2);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("answer Ryan's offer");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "an over-cap hit must not be cast, got {:?}",
        runner.state().waiting_for
    );
    assert_ne!(runner.state().objects[&hit].zone, Zone::Stack);
    let library = library(&runner);
    assert_eq!(library.first(), Some(&unreached));
    let mut bottom = library[1..].to_vec();
    bottom.sort_unstable();
    let mut expected = vec![hit, miss];
    expected.sort_unstable();
    assert_eq!(bottom, expected);
}

const RASHMI: &str = "Whenever you cast your first spell during each of your turns, exile the top card of target opponent's library and create a Treasure token. Then you may cast the exiled card without paying its mana cost if it's a spell with mana value less than the number of artifacts you control. If you don't cast it this way, you may cast it this turn.";

/// Rashmi and Ragavan with one other artifact (so two artifacts once the
/// Treasure is created) and a mana value 1 instant on top of P1's library.
fn rashmi_trigger() -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Rashmi and Ragavan", 2, 4, RASHMI);
    scenario.add_artifact_from_oracle(P0, "Bauble", "");
    scenario.add_basic_land(P0, engine::types::mana::ManaColor::White);
    let first = scenario
        .add_spell_to_hand(P0, "First Spell", false)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White],
        })
        .from_oracle_text("You gain 1 life.")
        .id();
    let exiled = scenario
        .add_spell_to_library_top(P1, "Opponent Instant", true)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue],
        })
        .from_oracle_text("You gain 2 life.")
        .id();
    let mut runner = scenario.build();
    runner.cast(first).commit();
    runner.advance_until_stack_empty();
    (runner, exiled)
}

/// CR 608.2g: accepting casts the exiled spell (mana value 1, two artifacts)
/// while the trigger resolves.
#[test]
fn rashmi_and_ragavan_casts_an_accepted_card_during_resolution() {
    let (mut runner, exiled) = rashmi_trigger();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected the cast offer, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Rashmi's cast");
    assert_eq!(runner.state().objects[&exiled].zone, Zone::Stack);
}

/// CR 608.2c: declining leaves the card in exile, castable this turn by the
/// card's own fallback permission.
#[test]
fn rashmi_and_ragavan_keeps_a_declined_card_castable_this_turn() {
    let (mut runner, exiled) = rashmi_trigger();
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline Rashmi's cast");
    runner.advance_until_stack_empty();
    let object = &runner.state().objects[&exiled];
    assert_eq!(object.zone, Zone::Exile);
    assert!(
        !object.casting_permissions.is_empty(),
        "the declined card keeps its cast-this-turn permission"
    );
}
