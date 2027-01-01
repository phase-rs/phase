//! CR 700.4 + CR 400.7 + CR 608.2h: "the number of artifacts that were put
//! into graveyards from the battlefield this turn" counts every
//! battlefield→graveyard move this turn of an object that was an artifact as it
//! last existed — any controller, any cause, tokens included (CR 111.7 +
//! CR 704.5d) — and nothing that reached a graveyard from another zone.
//!
//! Printed cards, driven through real public actions:
//!
//! * Anzrag's Rampage: "Destroy all artifacts you don't control, then exile the
//!   top X cards of your library, where X is the number of artifacts that were
//!   put into graveyards from the battlefield this turn. You may put a creature
//!   card exiled this way onto the battlefield. It gains haste. Return it to
//!   your hand at the beginning of the next end step."
//! * Structural Assault: "Destroy all artifacts, then Structural Assault deals
//!   damage to each creature equal to the number of artifacts that were put
//!   into graveyards from the battlefield this turn."
//!
//! Ruling (Anzrag's Rampage, 2024-02-02): it "counts the number of artifacts
//! that were put into graveyards from the battlefield this turn for any reason,
//! not just ones that were destroyed by Anzrag's Rampage. This includes any
//! artifact tokens …".
//!
//! Before this change the where-X clause lowered to `Unimplemented`, so the
//! Rampage exiled nothing, and Structural Assault's damage clause dealt none;
//! "a creature card exiled this way" lowered to a whole-set move.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{ManaChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// What the resolution prompts looked like while a board settled.
#[derive(Default)]
struct Prompts {
    optional: usize,
    /// The cards offered by each `EffectZoneChoice`, in order.
    zone_choices: Vec<Vec<ObjectId>>,
}

/// How to answer the resolution prompts.
#[derive(Clone, Copy)]
enum Answer {
    /// Accept "you may" and select the given card from the zone choice.
    Pick(ObjectId),
    /// Decline "you may".
    Decline,
}

fn mana_pool(scenario: &mut GameScenario, player: PlayerId) {
    let pool = [
        ManaType::Red,
        ManaType::Blue,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|color| (0..6).map(move |_| ManaUnit::new(color, ObjectId(0), false, Vec::new())))
    .collect();
    scenario.with_mana_pool(player, pool);
}

/// Pass priority and answer prompts until the stack is empty.
fn settle(runner: &mut GameRunner, answer: Answer) -> Prompts {
    let mut prompts = Prompts::default();
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return prompts,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                prompts.optional += 1;
                let accept = matches!(answer, Answer::Pick(_));
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("decide the optional effect");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                prompts.zone_choices.push(cards.clone());
                let Answer::Pick(card) = answer else {
                    panic!("a declined optional must not reach a zone choice");
                };
                runner
                    .act(GameAction::SelectCards { cards: vec![card] })
                    .expect("select the chosen card");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attack");
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("the board did not settle");
}

/// CR 605.3a + CR 701.21a: P0 activates Lotus Petal's "{T}, Sacrifice this
/// artifact: Add one mana of any color." — an artifact P0 controls is put into
/// a graveyard from the battlefield earlier this turn.
fn sacrifice_lotus_petal(runner: &mut GameRunner, petal: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: petal,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("activate Lotus Petal");
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseManaColor { .. } => {
                runner
                    .act(GameAction::ChooseManaColor {
                        choice: ManaChoice::SingleColor(ManaType::Red),
                        count: 1,
                    })
                    .expect("choose red");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt while activating Lotus Petal: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().objects[&petal].zone,
        Zone::Graveyard,
        "reach guard: Lotus Petal was sacrificed"
    );
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Cast Anzrag's Rampage from P0's hand and resolve it with `answer`.
fn cast_rampage(runner: &mut GameRunner, rampage: ObjectId, answer: Answer) -> Prompts {
    let _ = runner.cast(rampage).commit().stop_at_optional().resolve();
    settle(runner, answer)
}

/// Advance to the end step (declaring no attackers on the way) and settle it,
/// so any "at the beginning of the next end step" delayed trigger resolves
/// (CR 603.7a + CR 603.7c).
fn advance_to_end_step_and_settle(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        runner.declare_attackers(&[]).expect("no attack");
        runner.advance_to_end_step();
    }
    assert_eq!(runner.state().phase, Phase::End);
    settle(runner, Answer::Decline);
}

/// P1 needs a library: Chromatic Star's "When this artifact is put into a
/// graveyard from the battlefield, draw a card." must not deck P1.
fn opponent_library(scenario: &mut GameScenario) {
    let db = shared_card_db().expect("card database");
    for _ in 0..4 {
        scenario.add_real_card(P1, "Island", Zone::Library, db);
    }
}

/// A1: X counts an artifact P0 sacrificed earlier this turn plus the
/// opponent's artifacts the spell destroys; P0's own surviving artifact is not
/// destroyed ("you don't control").
#[test]
fn x_counts_sacrificed_and_destroyed_artifacts() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rampage = scenario.add_real_card(P0, "Anzrag's Rampage", Zone::Hand, db);
    let petal = scenario.add_real_card(P0, "Lotus Petal", Zone::Battlefield, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let opponent_artifacts = [
        scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db),
        scenario.add_real_card(P1, "Chromatic Star", Zone::Battlefield, db),
    ];
    opponent_library(&mut scenario);
    // `add_real_card` appends to the bottom, so these are top-first.
    let library: Vec<ObjectId> = [
        "Llanowar Elves",
        "Mountain",
        "Grizzly Bears",
        "Island",
        "Island",
    ]
    .into_iter()
    .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
    .collect();
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    sacrifice_lotus_petal(&mut runner, petal);
    let prompts = cast_rampage(&mut runner, rampage, Answer::Decline);

    for artifact in opponent_artifacts {
        assert_eq!(zone(&runner, artifact), Zone::Graveyard);
    }
    assert_eq!(
        zone(&runner, sol_ring),
        Zone::Battlefield,
        "\"you don't control\": P0's Sol Ring survives"
    );
    // X = Lotus Petal + Ornithopter + Chromatic Star = 3.
    assert_eq!(
        library
            .iter()
            .map(|&id| zone(&runner, id))
            .collect::<Vec<_>>(),
        vec![
            Zone::Exile,
            Zone::Exile,
            Zone::Exile,
            Zone::Library,
            Zone::Library
        ],
        "exactly the top three cards are exiled"
    );
    assert_eq!(
        prompts.optional, 1,
        "reach guard: the optional put was offered"
    );
}

/// A2: X counts an artifact token destroyed earlier this turn (ruling; CR 111.7
/// + CR 704.5d: the token reaches the graveyard before it ceases to exist).
#[test]
fn x_counts_an_artifact_token_destroyed_earlier() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rampage = scenario.add_real_card(P0, "Anzrag's Rampage", Zone::Hand, db);
    let strike_it_rich = scenario.add_real_card(P0, "Strike It Rich", Zone::Hand, db);
    let shatter = scenario.add_real_card(P0, "Shatter", Zone::Hand, db);
    opponent_library(&mut scenario);
    let library: Vec<ObjectId> = ["Mountain", "Island", "Island"]
        .into_iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(strike_it_rich).resolve();
    let treasure = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Treasure Token")
        .expect("Strike It Rich creates a Treasure");
    runner.cast(shatter).target_object(treasure).resolve();

    // Reach guard: the Treasure's battlefield→graveyard record exists, carrying
    // its last-known artifact type and token status, and the token is gone.
    assert!(
        runner.state().zone_changes_this_turn.iter().any(|record| {
            record.object_id == treasure
                && record.from_zone == Some(Zone::Battlefield)
                && record.to_zone == Zone::Graveyard
                && record.core_types.contains(&CoreType::Artifact)
                && record.is_token
        }),
        "the destroyed Treasure must leave a battlefield→graveyard token record"
    );
    assert!(!runner.state().battlefield.contains(&treasure));

    cast_rampage(&mut runner, rampage, Answer::Decline);
    assert_eq!(
        library
            .iter()
            .map(|&id| zone(&runner, id))
            .collect::<Vec<_>>(),
        vec![Zone::Exile, Zone::Library, Zone::Library],
        "X = 1: exactly the top card is exiled"
    );
}

/// A3: X ignores a nonartifact creature that died and an artifact card milled
/// from the library (it reached the graveyard, but not from the battlefield).
#[test]
fn x_ignores_dead_creatures_and_milled_artifacts() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rampage = scenario.add_real_card(P0, "Anzrag's Rampage", Zone::Hand, db);
    let fling = scenario.add_real_card(P0, "Fling", Zone::Hand, db);
    let thought_scour = scenario.add_real_card(P0, "Thought Scour", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let opponent_artifact = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
    opponent_library(&mut scenario);
    // Thought Scour mills Ornithopter and an Island and draws an Island; the
    // Rampage then sees Mountain, Forest.
    let milled_ornithopter = scenario.add_real_card(P0, "Ornithopter", Zone::Library, db);
    let rest: Vec<ObjectId> = ["Island", "Island", "Mountain", "Forest", "Island"]
        .into_iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();
    let (mountain, forest) = (rest[2], rest[3]);
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    runner
        .cast(fling)
        .sacrifice_with(&[bears])
        .target_player(P1)
        .resolve();
    assert_eq!(zone(&runner, bears), Zone::Graveyard, "Grizzly Bears died");
    runner.cast(thought_scour).target_player(P0).resolve();
    assert_eq!(
        zone(&runner, milled_ornithopter),
        Zone::Graveyard,
        "reach guard: an artifact card reached the graveyard from the library"
    );

    cast_rampage(&mut runner, rampage, Answer::Decline);
    assert_eq!(zone(&runner, opponent_artifact), Zone::Graveyard);
    // X = 1 (the opponent's Sol Ring only).
    assert_eq!(
        zone(&runner, mountain),
        Zone::Exile,
        "the top card is exiled"
    );
    assert_eq!(
        zone(&runner, forest),
        Zone::Library,
        "neither the dead creature nor the milled artifact raised X"
    );
}

struct RampageBoard {
    runner: GameRunner,
    rampage: ObjectId,
    elves: ObjectId,
    mountain: ObjectId,
    bears: ObjectId,
}

/// X = 3 (one earlier Lotus Petal sacrifice + two opponent artifacts), exiling
/// Llanowar Elves, Mountain and Grizzly Bears.
fn rampage_board_with_two_exiled_creatures() -> RampageBoard {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rampage = scenario.add_real_card(P0, "Anzrag's Rampage", Zone::Hand, db);
    let petal = scenario.add_real_card(P0, "Lotus Petal", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Chromatic Star", Zone::Battlefield, db);
    opponent_library(&mut scenario);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db);
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Library, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();
    sacrifice_lotus_petal(&mut runner, petal);
    RampageBoard {
        runner,
        rampage,
        elves,
        mountain,
        bears,
    }
}

/// A4: one creature card is chosen from the exiled cards; the noncreature
/// exiled card is never offered; the other creature stays exiled; the chosen
/// creature gains haste and returns to its owner's hand at the beginning of the
/// next end step (CR 603.7a + CR 603.7c).
#[test]
fn rampage_puts_one_exiled_creature_with_haste_and_returns_it() {
    let RampageBoard {
        mut runner,
        rampage,
        elves,
        mountain,
        bears,
    } = rampage_board_with_two_exiled_creatures();

    let prompts = cast_rampage(&mut runner, rampage, Answer::Pick(bears));
    assert_eq!(prompts.optional, 1);
    assert_eq!(
        prompts.zone_choices.len(),
        1,
        "exactly one creature card is chosen"
    );
    let mut offered = prompts.zone_choices[0].clone();
    offered.sort();
    let mut expected = vec![elves, bears];
    expected.sort();
    assert_eq!(
        offered, expected,
        "only the exiled creature cards are offered; the Mountain is not"
    );

    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert!(
        runner.state().objects[&bears].has_keyword(&Keyword::Haste),
        "\"It gains haste\""
    );
    assert_eq!(
        zone(&runner, elves),
        Zone::Exile,
        "the other creature stays"
    );
    assert_eq!(zone(&runner, mountain), Zone::Exile);

    advance_to_end_step_and_settle(&mut runner);
    assert_eq!(
        zone(&runner, bears),
        Zone::Hand,
        "\"Return it to your hand at the beginning of the next end step\""
    );
    assert!(runner.state().players[0].hand.contains(&bears));
    assert_eq!(zone(&runner, elves), Zone::Exile);
    assert_eq!(zone(&runner, mountain), Zone::Exile);
}

/// A5: declining the optional put moves nothing out of exile, and the next end
/// step returns nothing to hand.
#[test]
fn rampage_decline_puts_nothing() {
    let RampageBoard {
        mut runner,
        rampage,
        elves,
        mountain,
        bears,
    } = rampage_board_with_two_exiled_creatures();

    let prompts = cast_rampage(&mut runner, rampage, Answer::Decline);
    assert_eq!(
        prompts.optional, 1,
        "reach guard: the optional put was offered"
    );
    assert!(prompts.zone_choices.is_empty());
    for card in [elves, mountain, bears] {
        assert_eq!(zone(&runner, card), Zone::Exile, "all three stay exiled");
    }
    assert!(runner.state().stack.is_empty());

    advance_to_end_step_and_settle(&mut runner);
    for card in [elves, mountain, bears] {
        assert_eq!(
            zone(&runner, card),
            Zone::Exile,
            "nothing exiled returns at the next end step"
        );
        assert!(!runner.state().players[0].hand.contains(&card));
    }
}

/// A6: with no creature card among the exiled cards there is nothing to
/// choose, so no prompt is raised and the chain completes (CR 608.2d); the
/// next end step returns nothing to hand.
#[test]
fn rampage_with_no_exiled_creature_offers_nothing() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rampage = scenario.add_real_card(P0, "Anzrag's Rampage", Zone::Hand, db);
    scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    opponent_library(&mut scenario);
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Library, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Library, db);
    scenario.add_real_card(P0, "Island", Zone::Library, db);
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    let prompts = cast_rampage(&mut runner, rampage, Answer::Decline);
    assert_eq!(zone(&runner, mountain), Zone::Exile, "reach guard: X = 1");
    assert_eq!(zone(&runner, island), Zone::Library);
    assert_eq!(
        (prompts.optional, prompts.zone_choices.len()),
        (0, 0),
        "no creature card was exiled, so nothing is offered"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());

    advance_to_end_step_and_settle(&mut runner);
    assert_eq!(
        zone(&runner, mountain),
        Zone::Exile,
        "the exiled Mountain does not return at the next end step"
    );
    assert!(!runner.state().players[0].hand.contains(&mountain));
}

/// S1: Structural Assault deals damage equal to the number of artifacts put
/// into graveyards from the battlefield this turn — the ones it destroyed plus
/// one sacrificed earlier (ruling: "for any reason").
#[test]
fn structural_assault_counts_artifacts_put_into_graveyards_this_turn() {
    let db = shared_card_db().expect("card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let assault = scenario.add_real_card(P0, "Structural Assault", Zone::Hand, db);
    let petal = scenario.add_real_card(P0, "Lotus Petal", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Chromatic Star", Zone::Battlefield, db);
    let hill_giant = scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let spider = scenario.add_real_card(P1, "Giant Spider", Zone::Battlefield, db);
    opponent_library(&mut scenario);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    mana_pool(&mut scenario, P0);
    let mut runner = scenario.build();

    sacrifice_lotus_petal(&mut runner, petal);
    let _ = runner.cast(assault).commit().stop_at_optional().resolve();
    settle(&mut runner, Answer::Decline);

    // X = Lotus Petal + Ornithopter + Chromatic Star = 3.
    assert_eq!(
        zone(&runner, hill_giant),
        Zone::Graveyard,
        "3 damage kills a 3/3"
    );
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, spider), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&spider].damage_marked(Reader::Outside),
        3,
        "Giant Spider (2/4) is marked exactly X = 3 damage"
    );
}
