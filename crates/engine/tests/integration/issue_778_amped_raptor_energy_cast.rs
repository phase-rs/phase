//! Issue #778: Amped Raptor's energy cast happens while its trigger resolves.
//!
//! Oracle:
//!   First strike
//!   When this creature enters, you get {E}{E} (two energy counters). Then if you
//!   cast it from your hand, exile cards from the top of your library until you
//!   exile a nonland card. You may cast that card by paying an amount of {E} equal
//!   to its mana value rather than paying its mana cost.
//!
//! CR 608.2g: an effect that lets a player cast a spell during its resolution
//! has the player cast it then; the ruling says "You can't wait to cast it later
//! in the turn" and "If you choose not to cast the exiled nonland card ... that
//! card will remain in exile". CR 118.9: the energy is an alternative cost paid
//! instead of the mana cost. CR 107.14: paying {E} removes energy counters.
//!
//! Before the fix the trigger granted a lasting permission, so the exiled card
//! stayed castable for energy at any later priority window, turns afterwards.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, QuantityExpr, QuantityRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::game_state::{CastOfferKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const AMPED_RAPTOR: &str = "First strike\n\
When this creature enters, you get {E}{E} (two energy counters). Then if you cast it \
from your hand, exile cards from the top of your library until you exile a nonland card. \
You may cast that card by paying an amount of {E} equal to its mana value rather than \
paying its mana cost.";

fn db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture must load")
}

struct Table {
    runner: GameRunner,
    raptor: ObjectId,
    land: ObjectId,
    hit: ObjectId,
    /// A second nonland under `hit`, which only a wrong second exile would take.
    reserve: ObjectId,
    ephemerate: ObjectId,
}

/// Amped Raptor ({1}{R}) and Ephemerate in P0's hand with exactly {1}{R}
/// floating, and P0's library holding a land on top of `hit_name`, on top of
/// Savannah Lions.
fn table(hit_name: &str) -> Table {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let raptor = {
        let mut builder =
            scenario.add_creature_to_hand_from_oracle(P0, "Amped Raptor", 2, 1, AMPED_RAPTOR);
        builder
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .with_subtypes(vec!["Dinosaur"]);
        builder.id()
    };
    let land = scenario.add_real_card(P0, "Island", Zone::Library, db());
    let hit = scenario.add_real_card(P0, hit_name, Zone::Library, db());
    let reserve = scenario.add_real_card(P0, "Savannah Lions", Zone::Library, db());
    let ephemerate = scenario.add_real_card(P0, "Ephemerate", Zone::Hand, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    let library = &mut runner.state_mut().players[0].library;
    library.retain(|id| *id != land && *id != hit && *id != reserve);
    library.insert(0, reserve);
    library.insert(0, hit);
    library.insert(0, land);
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for mana in [ManaType::Red, ManaType::Colorless] {
        pool.add(ManaUnit::new(mana, ObjectId(0), false, vec![]));
    }
    Table {
        runner,
        raptor,
        land,
        hit,
        reserve,
        ephemerate,
    }
}

/// Cast Raptor from hand and resolve it, then its enters trigger, stopping at
/// the trigger's cast offer if it opens one.
fn cast_raptor_and_resolve_trigger(table: &mut Table) {
    table.runner.cast(table.raptor).commit();
    for _ in 0..40 {
        match table.runner.state().waiting_for.clone() {
            WaitingFor::CastOffer { .. } => return,
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                table
                    .runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } if !table.runner.state().stack.is_empty() => {
                table.runner.pass_holding_team().expect("pass priority");
            }
            _ => return,
        }
    }
}

fn energy(runner: &GameRunner) -> u32 {
    runner.state().players[0].energy
}

/// The open during-resolution offer's card and alternative cost.
fn open_offer(runner: &GameRunner) -> Option<(ObjectId, Option<AbilityCost>)> {
    match &runner.state().waiting_for {
        WaitingFor::CastOffer {
            kind:
                CastOfferKind::GraveyardPaidCast {
                    hit_card,
                    alternative_cost,
                    ..
                },
            ..
        } => Some((*hit_card, alternative_cost.clone())),
        _ => None,
    }
}

/// Whether the engine's legal-action surface offers a cast of `id`.
fn castable(runner: &GameRunner, id: ObjectId) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

/// CR 608.2g + CR 118.9 + CR 107.14: the trigger offers the cast while it
/// resolves, and accepting pays energy equal to the spell's mana value — here
/// all of it ({E}{E} for Grizzly Bears, mana value 2) — and no mana.
#[test]
fn raptor_offers_the_energy_cast_while_its_trigger_resolves() {
    let mut table = table("Grizzly Bears");
    cast_raptor_and_resolve_trigger(&mut table);

    assert_eq!(
        energy(&table.runner),
        2,
        "the trigger gives {{E}}{{E}} first"
    );
    let (offered, cost) = open_offer(&table.runner).expect(
        "the trigger must offer the cast while it resolves, not grant a lasting permission",
    );
    assert_eq!(offered, table.hit);
    assert_eq!(
        cost,
        Some(AbilityCost::PayEnergy {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::SelfManaValue,
            },
        })
    );
    assert_eq!(table.runner.state().objects[&table.hit].zone, Zone::Exile);

    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the energy cast");
    assert!(
        table
            .runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == table.hit),
        "the accepted card is cast onto the stack, found {:?}",
        table.runner.state().waiting_for
    );
    assert_eq!(
        energy(&table.runner),
        0,
        "the cast pays {{E}} equal to its mana value"
    );
    table.runner.advance_until_stack_empty();

    assert_eq!(
        table.runner.state().objects[&table.hit].zone,
        Zone::Battlefield
    );
    assert_eq!(
        table.runner.state().objects[&table.raptor].zone,
        Zone::Battlefield
    );
    assert_eq!(
        table.runner.state().objects[&table.land].zone,
        Zone::Exile,
        "an exiled land stays in exile"
    );
}

/// CR 118.9 + CR 202.3: the energy paid is the cast spell's own mana value, not
/// Amped Raptor's and not all the energy the player has: Llanowar Elves (mana
/// value 1) costs {E} and leaves one of the two.
#[test]
fn raptor_energy_cast_pays_the_spells_own_mana_value() {
    let mut table = table("Llanowar Elves");
    cast_raptor_and_resolve_trigger(&mut table);
    assert_eq!(
        open_offer(&table.runner).map(|(card, _)| card),
        Some(table.hit),
        "reach: the offer opens for the exiled card"
    );

    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the energy cast");
    assert_eq!(
        energy(&table.runner),
        1,
        "the cast pays {{E}} equal to its mana value 1"
    );
    table.runner.advance_until_stack_empty();
    assert_eq!(
        table.runner.state().objects[&table.hit].zone,
        Zone::Battlefield
    );
}

/// CR 608.2g: declining leaves the card in exile with nothing that lets it be
/// cast later, this turn or any other (the #778 report: still castable on
/// turn 4).
#[test]
fn raptor_declined_card_stays_exiled_and_uncastable() {
    let mut table = table("Grizzly Bears");
    cast_raptor_and_resolve_trigger(&mut table);
    assert!(
        open_offer(&table.runner).is_some(),
        "reach: the offer opens"
    );

    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Decline,
        })
        .expect("decline the energy cast");
    table.runner.advance_until_stack_empty();

    let hit = &table.runner.state().objects[&table.hit];
    assert_eq!(hit.zone, Zone::Exile);
    assert!(
        hit.casting_permissions.is_empty(),
        "no permission may outlive the declined offer, found {:?}",
        hit.casting_permissions
    );
    assert_eq!(energy(&table.runner), 2, "declining pays nothing");
    assert!(
        matches!(
            table.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ),
        "reach: back at a priority window"
    );
    assert!(
        !castable(&table.runner, table.hit),
        "the declined card must not be castable for energy afterwards"
    );
}

/// CR 118.9 + CR 107.14: a card whose mana value is more than the energy the
/// player has cannot be cast this way, so no offer opens and the card stays
/// exiled (Centaur Courser, mana value 3, against {E}{E}).
#[test]
fn raptor_offers_nothing_when_the_energy_falls_short() {
    let mut table = table("Centaur Courser");
    cast_raptor_and_resolve_trigger(&mut table);

    assert!(
        open_offer(&table.runner).is_none(),
        "an unpayable cast is not offered, found {:?}",
        table.runner.state().waiting_for
    );
    table.runner.advance_until_stack_empty();
    let hit = &table.runner.state().objects[&table.hit];
    assert_eq!(hit.zone, Zone::Exile);
    assert!(hit.casting_permissions.is_empty());
    assert_eq!(energy(&table.runner), 2);
    assert!(!castable(&table.runner, table.hit));
}

/// "Then if you cast it from your hand": a Raptor that enters any other way
/// (Ephemerate's flicker) still gets {E}{E} but exiles nothing and offers no
/// cast.
#[test]
fn raptor_not_cast_from_hand_exiles_nothing() {
    let mut table = table("Grizzly Bears");
    cast_raptor_and_resolve_trigger(&mut table);
    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Decline,
        })
        .expect("decline the first offer");
    table.runner.advance_until_stack_empty();
    assert_eq!(energy(&table.runner), 2);

    let library_before = table.runner.state().players[0].library.clone();
    assert_eq!(
        library_before.front(),
        Some(&table.reserve),
        "reach: a nonland the flickered Raptor could wrongly exile is on top"
    );
    table.runner.state_mut().players[0]
        .mana_pool
        .add(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    table
        .runner
        .cast(table.ephemerate)
        .target_object(table.raptor)
        .commit();
    for _ in 0..40 {
        match table.runner.state().waiting_for.clone() {
            WaitingFor::CastOffer { .. } => break,
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                table
                    .runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } if !table.runner.state().stack.is_empty() => {
                table.runner.pass_holding_team().expect("pass priority");
            }
            _ => break,
        }
    }

    assert!(
        open_offer(&table.runner).is_none(),
        "a Raptor that was not cast from hand offers no cast"
    );
    assert_eq!(
        energy(&table.runner),
        4,
        "the flickered Raptor still gets {{E}}{{E}}"
    );
    assert_eq!(
        table.runner.state().players[0].library,
        library_before,
        "nothing is exiled from the library"
    );
    assert!(table
        .runner
        .state()
        .battlefield
        .iter()
        .any(|id| table.runner.state().objects[id].name == "Amped Raptor"));
}

/// CR 118.9 + CR 608.2g: the alternative cost is charged wherever the offered
/// card is, not only in exile. A stand-in sorcery (the Conduit of Worlds shape
/// with Bismuth Mindrender's life cost) casts a graveyard card by paying life
/// equal to its mana value, and the cast is not free. No printed card casts a
/// card outside exile with a non-mana alternative cost during resolution (Amped
/// Raptor, The Infamous Cruelclaw and Bismuth Mindrender all cast from exile),
/// so this guards the every-zone read in `elected_cast_alternative_ability_cost`.
#[test]
fn alternative_cost_cast_from_a_graveyard_pays_the_alternative_cost() {
    const STAND_IN: &str = "Choose target creature card in your graveyard. You may cast \
        that card by paying life equal to its mana value rather than paying its mana cost.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Graveyard Life Cast", false, STAND_IN)
        .id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());

    runner.cast(spell).target_object(bears).commit();
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CastOffer { .. } => break,
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.pass_holding_team().expect("pass priority");
            }
            _ => break,
        }
    }
    let (offered, cost) = open_offer(&runner).expect("reach: the graveyard cast is offered");
    assert_eq!(offered, bears);
    assert!(
        matches!(cost, Some(AbilityCost::PayLife { .. })),
        "reach: the offer carries the life cost, got {cost:?}"
    );

    let life_before = runner.state().players[0].life;
    runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the life cast");
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().players[0].life,
        life_before - 2,
        "a graveyard card cast this way pays life equal to its mana value"
    );
}

/// CR 709.3a + CR 709.4b + CR 118.9: a split card exiled by the trigger is
/// offered when either half's mana value is payable, only a payable half can be
/// elected, and the energy paid is the chosen half's mana value (Assault, mana
/// value 1), not the combined value the card has in exile (Assault // Battery, 5).
#[test]
fn raptor_energy_cast_of_a_split_card_pays_the_chosen_half() {
    let mut table = table("Assault");
    cast_raptor_and_resolve_trigger(&mut table);
    assert_eq!(
        open_offer(&table.runner).map(|(card, _)| card),
        Some(table.hit),
        "a half the player can pay for is offered, found {:?}",
        table.runner.state().waiting_for
    );

    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the energy cast");
    // Battery (mana value 4) can't be paid with {E}{E}, so Assault is the only
    // face that may be elected and no face choice is asked.
    assert!(
        !matches!(
            table.runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ),
        "an unpayable half is not offered as a face"
    );
    for _ in 0..10 {
        if !matches!(
            table.runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            break;
        }
        table
            .runner
            .choose_first_legal_target()
            .expect("Assault targets any target");
    }
    assert_eq!(
        energy(&table.runner),
        1,
        "Assault costs {{E}} for its own mana value 1, found {:?}",
        table.runner.state().waiting_for
    );
}

/// CR 709.3a + CR 601.2f: the back half of a split card is judged and charged at
/// its own mana value too. Turn // Burn: Turn ({2}{U}, mana value 3) can't be
/// paid with {E}{E}, so Burn ({1}{R}, mana value 2) is the only half that can be
/// elected, and casting it spends both energy.
#[test]
fn raptor_energy_cast_of_a_split_card_pays_the_back_half() {
    let mut table = table("Turn");
    cast_raptor_and_resolve_trigger(&mut table);
    assert_eq!(
        open_offer(&table.runner).map(|(card, _)| card),
        Some(table.hit),
        "the payable back half opens the offer, found {:?}",
        table.runner.state().waiting_for
    );

    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the energy cast");
    assert!(
        !matches!(
            table.runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ),
        "Turn can't be paid, so no face choice is asked"
    );
    for _ in 0..10 {
        if !matches!(
            table.runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            break;
        }
        table
            .runner
            .choose_first_legal_target()
            .expect("Burn targets any target");
    }
    assert_eq!(
        energy(&table.runner),
        0,
        "Burn costs {{E}}{{E}} for its own mana value 2, found {:?}",
        table.runner.state().waiting_for
    );
    assert!(
        table
            .runner
            .state()
            .stack
            .iter()
            .any(|entry| table.runner.state().objects[&entry.source_id].name == "Burn"),
        "Burn, the back half, is the spell cast"
    );
}

/// CR 702.62a: only suspend's own last-counter cast gives a creature haste. A
/// suspended card that Amped Raptor exiles and casts for energy (Veiling
/// Oddity, mana value 4) enters without haste.
#[test]
fn raptor_energy_cast_of_a_suspend_creature_does_not_grant_haste() {
    let mut table = table("Veiling Oddity");
    table.runner.state_mut().players[0].energy = 2;
    cast_raptor_and_resolve_trigger(&mut table);
    assert_eq!(
        open_offer(&table.runner).map(|(card, _)| card),
        Some(table.hit),
        "reach: the offer opens with {{E}}{{E}}{{E}}{{E}}, found {:?}",
        table.runner.state().waiting_for
    );

    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the energy cast");
    table.runner.advance_until_stack_empty();

    let oddity = &table.runner.state().objects[&table.hit];
    assert_eq!(oddity.zone, Zone::Battlefield);
    assert_eq!(energy(&table.runner), 0);
    assert!(
        !oddity
            .keywords
            .iter()
            .any(|keyword| matches!(keyword, engine::types::keywords::Keyword::Haste)),
        "a cast that isn't suspend's last-counter cast gives no haste, found {:?}",
        oddity.keywords
    );
}

/// CR 118.9 + CR 118.9d + CR 601.2h: a spell that declares its kicker before
/// its targets (Bloodchief's Thirst: "If this spell was kicked, instead destroy
/// target creature or planeswalker") still pays the energy when cast through
/// Raptor's offer with the kicker unpaid: {E} for mana value 1, not nothing.
#[test]
fn raptor_energy_cast_of_a_kicker_spell_pays_the_energy() {
    let mut table = table("Bloodchief's Thirst");
    let bears = {
        let state = table.runner.state_mut();
        let card_id = engine::types::identifiers::CardId(state.next_object_id);
        let bears = engine::game::zones::create_object(
            state,
            card_id,
            engine::game::scenario::P1,
            "Opposing Bear".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&bears).unwrap();
        object
            .card_types
            .core_types
            .push(engine::types::card_type::CoreType::Creature);
        object.base_card_types = object.card_types.clone();
        object.set_power(Some(2));
        object.set_toughness(Some(2));
        object.mana_cost = ManaCost::generic(2);
        bears
    };
    cast_raptor_and_resolve_trigger(&mut table);
    assert_eq!(
        open_offer(&table.runner).map(|(card, _)| card),
        Some(table.hit),
        "reach: the offer opens, found {:?}",
        table.runner.state().waiting_for
    );

    table
        .runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("accept the energy cast");
    for _ in 0..10 {
        match table.runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                table
                    .runner
                    .act(GameAction::ChooseTarget {
                        target: Some(engine::types::ability::TargetRef::Object(bears)),
                    })
                    .expect("target the opposing creature");
            }
            _ => break,
        }
    }
    table.runner.advance_until_stack_empty();

    assert_eq!(
        energy(&table.runner),
        1,
        "the cast pays {{E}} for mana value 1, found {:?}",
        table.runner.state().waiting_for
    );
    assert_eq!(
        table.runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "Bloodchief's Thirst resolved and destroyed the creature"
    );
    assert!(
        matches!(
            table.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ) && table.runner.state().stack.is_empty(),
        "the cast completes and priority returns with an empty stack"
    );
}
