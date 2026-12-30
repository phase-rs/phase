//! CR 605.3a + CR 113.2c: lands granted the same mana ability by one resolved
//! effect (Divergent Growth: `Until end of turn, lands you control gain
//! "{T}: Add one mana of any color."`) carry distinct per-recipient grant
//! identities in layer 6, yet must still appear in `batch_siblings` and
//! bulk-activate through a single `ChooseManaColor` with `count > 1`.

use engine::game::scenario::{GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, ManaProduction};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, ManaChoice, ManaChoiceContext, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const DIVERGENT_GROWTH_ORACLE: &str =
    "Until end of turn, lands you control gain \"{T}: Add one mana of any color.\"";

#[test]
fn divergent_growth_lands_batch_activate_in_one_color_choice() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest_a = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let forest_b = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let forest_c = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let divergent_growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Divergent Growth", true, DIVERGENT_GROWTH_ORACLE)
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let mut runner = scenario.build();

    // Float {1} so casting Divergent Growth leaves all three Forests untapped.
    runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
        ManaType::Green,
        ObjectId(0),
        false,
        vec![],
    ));
    runner.cast(divergent_growth).resolve();

    let any_color_index = |land: ObjectId| -> usize {
        runner.state().objects[&land]
            .abilities
            .iter()
            .position(|ability| {
                matches!(
                    ability.effect.as_ref(),
                    Effect::Mana {
                        produced: ManaProduction::AnyOneColor { .. },
                        ..
                    }
                )
            })
            .expect("Forest gained any-color mana ability from Divergent Growth")
    };
    let idx_a = any_color_index(forest_a);
    let idx_b = any_color_index(forest_b);
    let idx_c = any_color_index(forest_c);

    // Reach guard: layer 6 stamped distinct per-recipient grant identities.
    let grant_a = runner.state().objects[&forest_a].abilities[idx_a]
        .activated_ability_grant
        .expect("layer 6 stamps activated_ability_grant on Forest A");
    let grant_b = runner.state().objects[&forest_b].abilities[idx_b]
        .activated_ability_grant
        .expect("layer 6 stamps activated_ability_grant on Forest B");
    let grant_c = runner.state().objects[&forest_c].abilities[idx_c]
        .activated_ability_grant
        .expect("layer 6 stamps activated_ability_grant on Forest C");
    assert_ne!(grant_a.recipient, grant_b.recipient);
    assert_ne!(grant_b.recipient, grant_c.recipient);

    // Activate Forest A's granted any-color mana ability: the other two Forests
    // must surface in `batch_siblings`.
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: forest_a,
            ability_index: idx_a,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating granted any-color mana ability succeeds");
    let WaitingFor::ChooseManaColor {
        context: ManaChoiceContext::ManaAbility(pending),
        ..
    } = &result.waiting_for
    else {
        panic!("expected ChooseManaColor, got {:?}", result.waiting_for);
    };
    assert_eq!(
        pending.batch_siblings,
        vec![forest_b, forest_c],
        "CR 605.3a: other lands sharing the Divergent Growth grant must be batch siblings"
    );

    // One ChooseManaColor with count = 3 activates all three Forests together.
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 3,
        })
        .expect("bulk ChooseManaColor activates all three Forests");

    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Blue),
        3,
        "all three Forests each produced one blue mana"
    );
    for land in [forest_a, forest_b, forest_c] {
        assert!(
            runner.state().objects[&land].tapped,
            "land {land:?} must be tapped after bulk activation"
        );
    }
}
