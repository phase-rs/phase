//! `DerivedViews::mana_values` carries the engine-reported mana values (CR 202.3) that the client
//! sorts by and collects evidence with, so it never adds up a mana cost itself. Every row
//! serializes `ClientGameStateRef::wrap` and checks its `derived` field; the server uses the same
//! derived-view builder in its own message envelope. Cards are real, loaded from the committed
//! card fixture; verbatim Oracle text:
//!
//! | Card | Mana cost | Oracle text |
//! |---|---|---|
//! | Fire // Ice | {1}{R} // {1}{U} | Fire: "Fire deals 2 damage divided as you choose among one or two targets." Ice: "Tap target permanent.\nDraw a card." |
//! | Surveillance Monitor | {3}{U} | "When this creature enters, you may collect evidence 4. (Exile cards with total mana value 4 or greater from your graveyard.)\nWhenever you collect evidence, create a 1/1 colorless Thopter artifact creature token with flying." |
//! | Mind Spring | {X}{U}{U} | "Draw X cards." |
//! | Soul Summons | {1}{W} | "Manifest the top card of your library. (Put it onto the battlefield face down as a 2/2 creature. Turn it face up any time for its mana cost if it's a creature card.)" |
//! | Crush the Weak | {2}{R} | "Crush the Weak deals 2 damage to each creature. If a creature dealt damage this way would die this turn, exile it instead.\nForetell {R} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)" |
//! | Delver of Secrets // Insectile Aberration | {U} // (none) | Delver: "At the beginning of your upkeep, look at the top card of your library. You may reveal that card. If an instant or sorcery card is revealed this way, transform this creature." Insectile Aberration: "Flying" |
//! | Lightning Bolt | {R} | "Lightning Bolt deals 3 damage to any target." |

use crate::support::shared_card_db;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn mana(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect()
}

/// The mana value the served wire carries for `id` to `viewer` (`None` = unseated), or
/// `None` when the map has no entry for it.
fn published(runner: &GameRunner, viewer: Option<PlayerId>, id: ObjectId) -> Option<u64> {
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), viewer))
        .expect("the client envelope serializes");
    wire["derived"]["mana_values"][id.0.to_string()].as_u64()
}

/// CR 701.59a + CR 202.3d + CR 709.4b: Fire // Ice alone is evidence 4. The published value
/// the prompt's total is added from reaches the minimum the engine accepts, the selection
/// exiles it, and Surveillance Monitor's "whenever you collect evidence" trigger then makes
/// its Thopter.
#[test]
fn split_card_in_graveyard_publishes_the_value_collect_evidence_accepts() {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let split = scenario.add_real_card(P0, "Fire", Zone::Graveyard, db);
    let monitor = scenario.add_real_card(P0, "Surveillance Monitor", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue; 4]));
    let mut runner = scenario.build();

    runner.cast(monitor).commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "reach: the enters trigger offers evidence, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("choose to collect evidence");
    let WaitingFor::CollectEvidenceChoice {
        cards,
        minimum_mana_value,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "reach: evidence prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((cards, minimum_mana_value), (vec![split], 4));
    assert_eq!(published(&runner, Some(P0), split), Some(4));

    runner
        .act(GameAction::SelectCards { cards: vec![split] })
        .expect("Fire // Ice alone is evidence 4");
    assert_eq!(runner.state().objects[&split].zone, Zone::Exile);

    // Completion boundary: the collect-evidence trigger has resolved.
    runner.advance_until_stack_empty();
    let thopters: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Thopter Token")
        .collect();
    assert_eq!(thopters.len(), 1, "one Thopter for one evidence collection");
    let thopter = thopters[0];
    assert_eq!(thopter.controller, P0);
    assert_eq!(thopter.zone, Zone::Battlefield);
    assert_eq!(thopter.power(Reader::Outside), Some(1));
    assert_eq!(thopter.toughness(Reader::Outside), Some(1));
    assert!(thopter.has_keyword(&Keyword::Flying));
    assert!(thopter.card_types.core_types.contains(&CoreType::Artifact));
    assert!(thopter.card_types.core_types.contains(&CoreType::Creature));
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "completion: priority after the trigger, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 400.2: a card in an opponent's hand publishes no mana value, while its owner sees it.
#[test]
fn hidden_hand_card_publishes_its_mana_value_only_to_its_owner() {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    let split = scenario.add_real_card(P0, "Fire", Zone::Hand, db);
    let runner = scenario.build();

    assert_eq!(published(&runner, Some(P0), split), Some(4));
    assert_eq!(published(&runner, Some(P1), split), None);
    assert_eq!(published(&runner, None, split), None);
}

/// CR 702.143a + CR 406.3a: a foretold card is exiled face down, so it has no
/// characteristics to publish, even to its owner, who may look at it.
#[test]
fn foretold_card_publishes_no_mana_value_even_to_its_owner() {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crush = scenario.add_real_card(P0, "Crush the Weak", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless; 2]));
    let mut runner = scenario.build();
    assert_eq!(
        published(&runner, Some(P0), crush),
        Some(3),
        "reach: Crush the Weak is mana value 3 in its owner's hand"
    );

    let card_id = runner.state().objects[&crush].card_id;
    runner
        .act(GameAction::Foretell {
            object_id: crush,
            card_id,
        })
        .expect("the {2} foretell special action");
    let foretold = &runner.state().objects[&crush];
    assert!(foretold.zone == Zone::Exile && foretold.face_down && foretold.foretold);
    assert_eq!(
        filter_state_for_viewer(runner.state(), P0).objects[&crush].name,
        "Crush the Weak",
        "reach: the owner may look at the foretold card, so the projection did not hide it"
    );

    assert_eq!(published(&runner, Some(P0), crush), None);
    assert_eq!(published(&runner, Some(P1), crush), None);
}

/// CR 708.2a + CR 701.40a + CR 202.3a: a manifested card has no mana cost, so its mana value
/// is 0 and no viewer gets an entry that would tell them about the split card underneath.
#[test]
fn manifested_split_card_publishes_no_mana_value() {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db);
    let split = scenario.add_real_card(P0, "Fire", Zone::Library, db);
    scenario.with_mana_pool(P0, mana(&[ManaType::White, ManaType::Colorless]));
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&split].effective_mana_value(),
        4,
        "reach: Fire // Ice is mana value 4 before it is manifested"
    );

    runner.cast(summons).resolve();
    runner.advance_until_stack_empty();

    let manifested = &runner.state().objects[&split];
    assert!(manifested.face_down && manifested.zone == Zone::Battlefield);
    assert_eq!(published(&runner, Some(P0), split), None);
    assert_eq!(published(&runner, Some(P1), split), None);
}

/// CR 202.3e: X counts as 0 in hand and graveyard, and as the chosen value once the cast is
/// finalized on the stack.
#[test]
fn x_spell_publishes_its_chosen_x_only_on_the_stack() {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spring = scenario.add_real_card(P0, "Mind Spring", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue; 5]));
    let mut runner = scenario.build();
    assert_eq!(published(&runner, Some(P0), spring), Some(2));

    runner.cast(spring).x(3).commit();
    assert_eq!(runner.state().objects[&spring].zone, Zone::Stack);
    assert_eq!(published(&runner, Some(P1), spring), Some(5));

    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&spring].zone, Zone::Graveyard);
    assert_eq!(published(&runner, Some(P0), spring), Some(2));
}

/// CR 202.3b + CR 712.6d: a transformed Delver of Secrets shows Insectile Aberration, which
/// has no mana cost, yet its mana value is its front face's {U}, for its controller and its
/// opponent alike. Delver is under P1 because its upkeep trigger fires only on P1's own turn
/// and the phase transition is what fires it.
#[test]
fn transformed_permanent_publishes_its_front_face_mana_value() {
    let db = shared_card_db().expect("card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let delver = scenario.add_real_card(P1, "Delver of Secrets", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Library, db);
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().players[1]
            .library
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![bolt],
        "reach: Lightning Bolt is P1's only, so top, library card"
    );
    assert_eq!(
        runner.state().objects[&delver]
            .back_face
            .as_ref()
            .map(|face| face.name.as_str()),
        Some("Insectile Aberration"),
        "reach: Delver has its back face to transform into"
    );
    assert_eq!(published(&runner, Some(P0), delver), Some(1));

    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert!(
        !runner.state().stack.is_empty(),
        "reach: the upkeep trigger is on the stack"
    );

    // Drive the trigger to the end of its own resolution and stop: the next priority pass
    // would end the upkeep (CR 503.1 -> CR 504.1).
    let mut answered = false;
    for _ in 0..20 {
        if runner.state().stack.is_empty()
            && !matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            )
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => {
                answered = runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .is_ok();
                if !answered {
                    break;
                }
            }
            WaitingFor::Priority { .. } => {
                if runner.act(GameAction::PassPriority).is_err() {
                    break;
                }
            }
            _ => break,
        }
    }

    let state = runner.state();
    assert!(answered, "reach: the reveal was offered and accepted");
    assert!(state.stack.is_empty(), "reach: the trigger has resolved");
    assert!(
        !matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { .. } | WaitingFor::GameOver { .. }
        ),
        "reach: the drive ended live and unparked, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.phase, Phase::Upkeep, "reach: still inside the upkeep");
    assert_eq!(state.last_revealed_ids.len(), 1, "reach: one card revealed");
    let aberration = &state.objects[&delver];
    assert!(aberration.transformed, "reach: Delver transformed");
    assert_eq!(aberration.name, "Insectile Aberration");
    assert_eq!(
        aberration.mana_cost,
        ManaCost::NoCost,
        "reach: the face shown has no mana cost, so a 1 can only come from the front face"
    );

    assert_eq!(published(&runner, Some(P1), delver), Some(1));
    assert_eq!(published(&runner, Some(P0), delver), Some(1));
}
