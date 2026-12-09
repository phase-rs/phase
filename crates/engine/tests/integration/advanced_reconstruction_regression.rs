use engine::game::scenario::{GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CastingPermission, Duration};
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

#[test]
fn advanced_reconstruction_randomly_exiles_and_grants_play_permission() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    let _advanced_reconstruction =
        scenario.add_real_card(P0, "Advanced Reconstruction", Zone::Battlefield, db);
    let draw_card = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let milled_card = scenario.add_real_card(P0, "Memnite", Zone::Library, db);
    let graveyard_card = scenario.add_real_card(P0, "Ornithopter", Zone::Graveyard, db);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.state_mut().turn_number = 2;
    runner.state_mut().phase = Phase::Untap;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // CR 117.1c: priority opens during Upkeep + Draw, so we use the
    // helper that drains them after `auto_advance` to land in PreCombatMain.
    let waiting = runner.auto_advance_to_main_phase();

    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(
        matches!(waiting, WaitingFor::Priority { player } if player == P0),
        "expected P0 priority after Advanced Reconstruction trigger queued, got {waiting:?}"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Advanced Reconstruction must place exactly one trigger on the stack"
    );
    assert!(
        matches!(
            runner.state().stack[0].kind,
            StackEntryKind::TriggeredAbility { .. }
        ),
        "Advanced Reconstruction stack entry must be a triggered ability, got {:?}",
        runner.state().stack[0].kind
    );
    assert_eq!(
        runner.state().objects[&draw_card].zone,
        Zone::Hand,
        "draw step should draw the top library card before the trigger resolves"
    );
    assert_eq!(
        runner.state().objects[&milled_card].zone,
        Zone::Library,
        "the second library card should remain available for the trigger's mill step"
    );

    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P0 should be able to pass priority");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::EffectZoneChoice { .. }
        ),
        "random graveyard exile must not prompt after the first priority pass"
    );

    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P1 should be able to pass priority and resolve the trigger");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::EffectZoneChoice { .. }
        ),
        "random graveyard exile must not prompt during trigger resolution"
    );

    let eligible = [milled_card, graveyard_card];
    let exiled: Vec<_> = eligible
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].zone == Zone::Exile)
        .collect();
    assert_eq!(
        exiled.len(),
        1,
        "engine must randomly exile exactly one eligible graveyard card; zones={:?}",
        eligible
            .iter()
            .map(|id| (*id, runner.state().objects[id].zone))
            .collect::<Vec<_>>()
    );
    assert!(
        matches!(
            runner.state().objects[&milled_card].zone,
            Zone::Graveyard | Zone::Exile
        ),
        "the trigger must mill the second library card before random exile; zone={:?}",
        runner.state().objects[&milled_card].zone
    );

    let exiled_card = exiled[0];
    let permissions = &runner.state().objects[&exiled_card].casting_permissions;
    assert!(
        permissions.iter().any(|permission| matches!(
            permission,
            CastingPermission::PlayFromExile {
                duration: Duration::UntilEndOfTurn,
                granted_to,
                ..
            } if *granted_to == P0
        )),
        "exiled card must receive PlayFromExile until end of turn for P0; permissions={permissions:?}"
    );

    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "expected P0 priority after the trigger resolves, got {:?}",
        runner.state().waiting_for
    );

    let actions = engine::ai_support::legal_actions(runner.state());
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == exiled_card
        )),
        "legal_actions must expose casting the exiled zero-cost card; actions={actions:?}"
    );
}

/// Which graveyard card Advanced Reconstruction's random exile took.
enum ExiledPick {
    /// The card the trigger milled (Memnite).
    Milled,
    /// The card that was already in the graveyard (Ornithopter).
    PreExisting,
}

/// Advanced Reconstruction's verbatim Oracle text (MTGJSON 5.3.0+20261129).
const ADVANCED_RECONSTRUCTION: &str = "(Gain the next level as a sorcery to add its ability.)\nAt the beginning of your first main phase, mill a card, then exile a card from your graveyard at random. You may play the exiled card this turn.\n{1}{R}: Level 2\nWhenever one or more cards leave your graveyard, this Class deals 2 damage to each opponent.\n{1}{R}: Level 3\nSpells you cast from anywhere other than your hand cost {2} less to cast.";

/// Advanced Reconstruction level 1: "At the beginning of your first main
/// phase, mill a card, then exile a card from your graveyard at random. You
/// may play the exiled card this turn."
///
/// CR 608.2c + CR 701.17a: the mill and the exile publish into the same chain
/// set, but "the exiled card" names only the card the exile instruction
/// exiled. Per seed this witness asserts the exiled card carries the
/// this-turn permission and is castable from exile, while the card left in
/// the graveyard — milled or pre-existing — carries no permission, is absent
/// from `legal_actions`, and cannot be cast from the graveyard. Returns which
/// card the random pick took.
///
/// This path parses the Oracle text live through the Class route (the `Class`
/// subtype is set before `from_oracle_text`, so the level bars are sectioned),
/// so a parser-only revert flips it.
fn advanced_reconstruction_exile_outcome(seed: u64) -> ExiledPick {
    let mut scenario = GameScenario::new_n_player(2, seed);
    let _advanced_reconstruction = scenario
        .add_creature(P0, "Advanced Reconstruction", 0, 0)
        .as_enchantment()
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Red],
        })
        .with_subtypes(vec!["Class"])
        .from_oracle_text(ADVANCED_RECONSTRUCTION)
        .id();
    // Library, bottom first: Memnite under Island, so the draw step draws
    // Island and the trigger mills Memnite.
    let memnite = scenario
        .add_creature_to_library_top(P0, "Memnite", 1, 1)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![],
        })
        .id();
    let draw_card = scenario.add_land_to_library_top(P0, "Island").id();
    let ornithopter = scenario
        .add_creature_to_graveyard(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![],
        })
        .id();

    let mut runner = scenario.build();
    let p1_life = runner.state().players[1].life;

    runner.state_mut().turn_number = 2;
    runner.state_mut().phase = Phase::Untap;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let _ = runner.auto_advance_to_main_phase();
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().objects[&draw_card].zone, Zone::Hand);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "seed {seed}: Advanced Reconstruction's trigger must be on the stack"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority and the trigger resolves");

    // Completion boundary: the trigger resolved fully and P0 holds priority in
    // the main phase with an empty stack (sorcery timing for both cards).
    assert!(
        runner.state().stack.is_empty(),
        "seed {seed}: stack drained"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "seed {seed}: expected P0 priority, got {:?}",
        runner.state().waiting_for
    );
    // CR 716.2a: the level-2 "whenever one or more cards leave your
    // graveyard" trigger applies only while the Class is level 2 or higher;
    // at level 1 the graveyard exile deals no damage.
    assert_eq!(
        runner.state().players[1].life,
        p1_life,
        "seed {seed}: the level-2 trigger is inactive at level 1"
    );

    let zone_of =
        |runner: &engine::game::scenario::GameRunner, id| runner.state().objects[&id].zone;
    let (exiled, stayed, pick) = match (zone_of(&runner, memnite), zone_of(&runner, ornithopter)) {
        (Zone::Exile, Zone::Graveyard) => (memnite, ornithopter, ExiledPick::Milled),
        (Zone::Graveyard, Zone::Exile) => (ornithopter, memnite, ExiledPick::PreExisting),
        zones => panic!(
            "seed {seed}: the trigger must mill Memnite and exile exactly one graveyard card; \
             (memnite, ornithopter) zones = {zones:?}"
        ),
    };

    let has_play_permission = |runner: &engine::game::scenario::GameRunner, id| {
        runner.state().objects[&id]
            .casting_permissions
            .iter()
            .any(|permission| {
                matches!(
                    permission,
                    CastingPermission::PlayFromExile {
                        duration: Duration::UntilEndOfTurn,
                        granted_to,
                        ..
                    } if *granted_to == P0
                )
            })
    };
    let offers_cast = |runner: &engine::game::scenario::GameRunner, id| {
        engine::ai_support::legal_actions(runner.state())
            .iter()
            .any(|action| {
                matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id)
            })
    };

    // Positive reach guard: "the exiled card" is playable this turn.
    assert!(
        has_play_permission(&runner, exiled),
        "seed {seed}: the exiled card must carry PlayFromExile until end of turn; permissions={:?}",
        runner.state().objects[&exiled].casting_permissions
    );
    assert!(
        offers_cast(&runner, exiled),
        "seed {seed}: legal_actions must offer casting the exiled card"
    );

    // CR 608.2c: the card left in the graveyard (whether milled or
    // pre-existing) is not "the exiled card".
    let stayed_permissions = &runner.state().objects[&stayed].casting_permissions;
    assert!(
        !stayed_permissions
            .iter()
            .any(|permission| matches!(permission, CastingPermission::PlayFromExile { .. })),
        "seed {seed}: the graveyard card must not get a play permission; permissions={stayed_permissions:?}"
    );
    assert!(
        !offers_cast(&runner, stayed),
        "seed {seed}: legal_actions must not offer casting the graveyard card"
    );
    let stayed_card_id = runner.state().objects[&stayed].card_id;
    let _ = runner.act(GameAction::CastSpell {
        object_id: stayed,
        card_id: stayed_card_id,
        targets: vec![],
        payment_mode: Default::default(),
    });
    assert_eq!(
        zone_of(&runner, stayed),
        Zone::Graveyard,
        "seed {seed}: the graveyard card cannot be cast"
    );
    assert!(
        runner.state().stack.is_empty(),
        "seed {seed}: the refused cast put nothing on the stack"
    );

    // The exiled card is cast from exile and resolves onto the battlefield.
    let cast = runner.cast(exiled).resolve();
    assert_eq!(
        cast.zone_of(exiled),
        Zone::Battlefield,
        "seed {seed}: the exiled zero-cost artifact creature resolves onto the battlefield"
    );

    pick
}

/// The random pick is over the whole post-mill graveyard, so the witness is
/// swept over a fixed seed set and must see both outcomes: the pre-existing
/// Ornithopter exiled (the milled Memnite must then stay unplayable in the
/// graveyard — the #9123 defect) and the milled Memnite exiled (it is then
/// "the exiled card" and must stay playable, guarding against over-filtering).
#[test]
fn advanced_reconstruction_milled_card_gets_no_play_permission() {
    const SEEDS: [u64; 24] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
    ];
    let mut saw_milled = false;
    let mut saw_preexisting = false;
    for seed in SEEDS {
        match advanced_reconstruction_exile_outcome(seed) {
            ExiledPick::Milled => saw_milled = true,
            ExiledPick::PreExisting => saw_preexisting = true,
        }
    }
    assert!(
        saw_milled && saw_preexisting,
        "seeds {SEEDS:?} produced one outcome only (milled: {saw_milled}, pre-existing: {saw_preexisting})"
    );
}
