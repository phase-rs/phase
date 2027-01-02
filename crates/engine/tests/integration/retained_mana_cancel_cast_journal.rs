//! Regression: a cancelled cast must not leave a retained mana pip that the
//! resolved-rules journal no longer vouches for in a pool still marked verified.
//!
//! Upwelling keeps P0's {C}{C} across the turn boundary, where the journal resets
//! and the pool turns unverified. Casting Uro, Titan of Nature's Wrath with
//! Escape pays {G}{G}{U}{U} from the lands, so the payment entry re-journals the
//! retained pips without changing the serialized pool. Cancelling at the exile
//! prompt rewinds the journal past those records while the live pool kept its
//! verified mark, and the next spend of a retained pip used to panic with
//! "every paid mana pip must have one unique journal producer".
//!
//! Cards (verbatim Oracle text, Scryfall):
//! - Upwelling ({3}{G}): "Players don't lose unspent mana as steps and phases end."
//! - Uro, Titan of Nature's Wrath ({1}{G}{U}): "When Uro enters, sacrifice it unless it
//!   escaped.\nWhenever Uro enters or attacks, you gain 3 life and draw a card, then you may
//!   put a land card from your hand onto the battlefield.\nEscape—{G}{G}{U}{U}, Exile five
//!   other cards from your graveyard. (You may cast this card from your graveyard for its
//!   escape cost.)"
//! - Mind Stone ({2}): "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card."
//!
//! CR references (verified against docs/MagicCompRules.txt):
//!   - CR 106.4: each player's mana pool empties at the end of each step and phase; Upwelling's effect keeps it.
//!   - CR 734.1: an undone action is reversed and any payments already made are canceled.

use crate::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, GameState, PayCostKind, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaPipId, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::resolved_commands::ManaPaymentRecipient;
use engine::types::zones::{ExileCostSourceZone, Zone};

struct Board {
    runner: GameRunner,
    uro: ObjectId,
    mind_stone: ObjectId,
    retained: Vec<ManaUnit>,
}

/// Every verified pool's pips each have a journal producer.
fn assert_pool_provenance_sound(state: &GameState, when: &str) {
    for player in state.players.iter() {
        let pool = &player.mana_pool;
        assert!(
            !pool.is_verified()
                || pool
                    .units()
                    .all(|unit| state.resolved_rules_journal.has_produced_pip(unit.pip_id)),
            "{when}: {:?}'s pool is verified but holds a pip with no journal producer",
            player.id
        );
    }
}

/// The units' pip ids in order; `ManaUnit` equality ignores `pip_id`.
fn pip_ids(units: impl IntoIterator<Item = ManaUnit>) -> Vec<ManaPipId> {
    units.into_iter().map(|unit| unit.pip_id).collect()
}

/// P0 controls Upwelling, two Forests and two Islands, holds Mind Stone, and has Uro plus five
/// other cards in the graveyard. P0's {C}{C} floats through P1's turn into P0's next main phase.
fn retained_colorless_board() -> Board {
    let db = shared_card_db().expect("the fixture holds every card this test names");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Upwelling", Zone::Battlefield, db);
    for land in ["Forest", "Forest", "Island", "Island"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let mind_stone = scenario.add_real_card(P0, "Mind Stone", Zone::Hand, db);
    let uro = scenario.add_real_card(P0, "Uro, Titan of Nature's Wrath", Zone::Graveyard, db);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    }
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    let start_turn = runner.state().turn_number;
    let retained: Vec<ManaUnit> = runner.state().players[0].mana_pool.units().collect();
    assert_eq!(retained.len(), 2, "reach: {{C}}{{C}} floats");
    let retained_pips = pip_ids(retained.clone());
    assert!(
        retained_pips.iter().all(|pip| pip.0 != 0) && retained_pips[0] != retained_pips[1],
        "reach: the retained pips are stamped and distinct, got {retained_pips:?}"
    );

    for _ in 0..120 {
        let state = runner.state();
        if state.active_player == P0
            && state.turn_number > start_turn
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("the turns advance");
    }
    let state = runner.state();
    assert!(
        state.active_player == P0
            && state.turn_number > start_turn
            && state.phase == Phase::PreCombatMain,
        "reach: P0's next main phase, got {:?} turn {} {:?}",
        state.active_player,
        state.turn_number,
        state.phase
    );
    // CR 106.4: Upwelling kept the mana through every step and phase end.
    assert_eq!(
        state.players[0].mana_pool.units().collect::<Vec<_>>(),
        retained,
        "reach: the pool holds exactly the retained {{C}}{{C}}"
    );
    assert_eq!(
        pip_ids(state.players[0].mana_pool.units()),
        retained_pips,
        "reach: the retained pips keep their ids across the turn boundary"
    );
    assert!(
        retained
            .iter()
            .all(|unit| !state.resolved_rules_journal.has_produced_pip(unit.pip_id)),
        "reach: the turn-start journal reset dropped the retained pips' producers"
    );
    assert!(
        !state.players[0].mana_pool.is_verified(),
        "reach: the journal reset leaves the retained pool unverified"
    );
    Board {
        runner,
        uro,
        mind_stone,
        retained,
    }
}

/// Casts Uro with Escape (Auto payment from the lands), then cancels at the graveyard-exile
/// prompt.
fn escape_uro_then_cancel(board: &mut Board) {
    let runner = &mut board.runner;
    let card_id = runner.state().objects[&board.uro].card_id;
    let prompt = runner
        .act(GameAction::CastSpell {
            object_id: board.uro,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Uro's escape cast enters the pipeline")
        .waiting_for;
    assert!(
        matches!(
            prompt,
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone {
                    zone: ExileCostSourceZone::Graveyard
                },
                count: 5,
                ..
            }
        ),
        "reach: the escape exile prompt, got {prompt:?}"
    );
    let state = runner.state();
    assert!(
        matches!(
            state.stack.get(0).map(|entry| &entry.kind),
            Some(StackEntryKind::Spell { .. })
        ),
        "reach: Uro is being cast"
    );
    assert_eq!(
        state.players[0].mana_pool.units().collect::<Vec<_>>(),
        board.retained,
        "reach: the lands paid {{G}}{{G}}{{U}}{{U}}; the serialized pool is unchanged"
    );
    assert_eq!(
        pip_ids(state.players[0].mana_pool.units()),
        pip_ids(board.retained.clone()),
        "reach: the payment entry kept the retained pip ids"
    );
    assert!(
        state.players[0].mana_pool.is_verified()
            && board
                .retained
                .iter()
                .all(|unit| state.resolved_rules_journal.has_produced_pip(unit.pip_id)),
        "reach: the payment entry re-journaled the retained pips"
    );

    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be cancelled at the exile prompt");
    let state = runner.state();
    assert!(
        state.stack.is_empty(),
        "reach: the cancelled cast left the stack"
    );
    assert_eq!(state.objects[&board.uro].zone, Zone::Graveyard);
}

/// CR 734.1 + CR 106.4: the cancel rewinds the journal past the producer records the payment
/// entry wrote for the retained mana, so the pool can't stay verified; the units themselves,
/// pip ids included, are untouched.
#[test]
fn cancelled_escape_cast_does_not_leave_retained_pips_verified_without_producers() {
    let mut board = retained_colorless_board();
    escape_uro_then_cancel(&mut board);
    let state = board.runner.state();
    assert_pool_provenance_sound(state, "after CancelCast");
    assert_eq!(
        state.players[0].mana_pool.units().collect::<Vec<_>>(),
        board.retained,
        "the cancel changes provenance only: same units and riders"
    );
    assert_eq!(
        pip_ids(state.players[0].mana_pool.units()),
        pip_ids(board.retained.clone()),
        "the cancel keeps the retained pip ids"
    );
}

/// CR 734.1 + CR 106.4: after the cancel, the retained {C}{C} still pays for Mind Stone.
#[test]
fn retained_mana_pays_for_a_spell_after_a_cancelled_cast() {
    let mut board = retained_colorless_board();
    escape_uro_then_cancel(&mut board);
    let runner = &mut board.runner;
    let card_id = runner.state().objects[&board.mind_stone].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: board.mind_stone,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Mind Stone is castable with the retained {C}{C}");
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "the cast completes, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&board.mind_stone].zone, Zone::Stack);
    // The journal records the spend against Mind Stone's object id; the
    // incarnation it records is the engine's payment-time one, which this test
    // does not pin. Uro's rewound records name a different object.
    let mut paid: Vec<ManaPipId> = state
        .resolved_rules_journal
        .spent_mana()
        .iter()
        .filter(|spent| {
            matches!(&spent.recipient, ManaPaymentRecipient::Object(recipient)
                if recipient.object_id == board.mind_stone)
        })
        .map(|spent| spent.unit.pip_id)
        .collect();
    paid.sort();
    let mut retained_pips = pip_ids(board.retained.clone());
    retained_pips.sort();
    assert_eq!(
        paid, retained_pips,
        "Mind Stone's payment spent exactly the retained pips"
    );
    let remaining: Vec<_> = state.players[0]
        .mana_pool
        .units()
        .map(|unit| unit.pip_id)
        .collect();
    assert!(
        board
            .retained
            .iter()
            .all(|unit| !remaining.contains(&unit.pip_id)),
        "reach: the retained pips paid for Mind Stone, pool now {remaining:?}"
    );
    let journal = &state.resolved_rules_journal;
    assert!(
        board
            .retained
            .iter()
            .all(|unit| journal.has_produced_pip(unit.pip_id)),
        "spending re-journaled the retained pips' producers"
    );
}
