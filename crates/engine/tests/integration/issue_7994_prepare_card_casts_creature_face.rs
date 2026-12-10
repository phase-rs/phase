//! Issue #7994: Grave Researcher // Reanimate (`layout: prepare`) was reported
//! to be cast from hand as its prepare spell (Reanimate) instead of as the
//! Troll Warlock creature.
//!
//! CR 722.3: "Preparation cards can't be cast using the alternative
//! characteristics found within their inset frames. Rather, these
//! characteristics are used to define characteristics of copies which may be
//! cast." CR 722.4: "In every zone, a preparation card has only its normal
//! characteristics." So casting a preparation card from hand always casts its
//! normal (creature) face, with no face choice, and the prepare spell is only
//! ever cast as a copy while the permanent is prepared (CR 722.3c).
//!
//! Grave Researcher is not in the committed integration card fixture, so this
//! test uses Stensian Sanguinist // Exsanguinate, the fixture card with the
//! identical shape: a black creature main face whose prepare spell is a
//! reprinted sorcery stored under a bracketed, oracle-id-qualified key
//! (`exsanguinate [<oracle id>]`, as Grave Researcher's is `reanimate [<oracle
//! id>]`). The prepare-layout cast path does not depend on which card it is.

use engine::database::CardDatabase;
use engine::game::scenario::{GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const CREATURE_FACE: &str = "Stensian Sanguinist";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load for the prepare-card test")
}

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|t| ManaUnit::new(*t, ObjectId(0), false, vec![]))
        .collect()
}

#[test]
fn preparation_card_cast_from_hand_is_its_creature_face() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let card = scenario.add_real_card(P0, CREATURE_FACE, Zone::Hand, db());
    // Exactly the creature face's {1}{B}.
    scenario.with_mana_pool(P0, mana(&[ManaType::Black, ManaType::Colorless]));
    let mut runner = scenario.build();

    // Reach guard: this really is a preparation card carrying its prepare
    // spell as alternative characteristics (CR 722.2), so the cast path under
    // test is the prepare-layout one.
    let in_hand = &runner.state().objects[&card];
    assert_eq!(in_hand.name, CREATURE_FACE);
    assert!(
        in_hand.back_face.is_some(),
        "the preparation card must carry its prepare spell"
    );

    // CR 722.3: no face choice. The cast driver panics on an Adventure /
    // modal-face prompt and on an X announcement (Exsanguinate costs {X}{B}{B})
    // that this cast does not declare, so reaching the stack already proves
    // the prepare face was not offered.
    let commit = runner.cast(card).commit();
    let state = commit.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.stack.len(), 1);
    let spell = &state.objects[&card];
    assert_eq!(spell.zone, Zone::Stack);
    // CR 722.4: the spell on the stack has only its normal characteristics.
    assert_eq!(spell.name, CREATURE_FACE, "the creature face is cast");
    assert!(
        spell.card_types.core_types.contains(&CoreType::Creature)
            && !spell.card_types.core_types.contains(&CoreType::Sorcery),
        "the spell on the stack must be the creature, got {:?}",
        spell.card_types.core_types
    );
    assert_eq!(
        spell.prepared_copy_source, None,
        "a hand cast is not a prepared-copy cast (CR 722.3c)"
    );
    assert_eq!(
        state.players[P0.0 as usize].mana_pool.total(),
        0,
        "the creature face's {{1}}{{B}} was paid"
    );

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let permanent = &runner.state().objects[&card];
    assert_eq!(permanent.zone, Zone::Battlefield);
    assert_eq!(permanent.name, CREATURE_FACE);
    assert!(permanent
        .card_types
        .core_types
        .contains(&CoreType::Creature));
}
