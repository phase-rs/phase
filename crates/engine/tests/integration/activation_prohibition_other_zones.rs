//! CR 109.2: "artifacts", "creatures" and "planeswalkers" in an activation prohibition (Karn, the
//! Great Creator; Clarion Conqueror) mean permanents on the battlefield, so cards in a hand or a
//! graveyard keep their activated abilities. CR 109.2c: "sources with the chosen name" (Pithing
//! Needle) reaches every zone.
//!
//! Oracle texts are verbatim from Scryfall.

use engine::ai_support::legal_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const KARN: &str = "Activated abilities of artifacts your opponents control can't be activated.\n+1: Until your next turn, up to one target noncreature artifact becomes an artifact creature with power and toughness each equal to its mana value.\n−2: You may reveal an artifact card you own from outside the game or choose a face-up artifact card you own in exile. Put that card into your hand.";
const CLARION_CONQUEROR: &str =
    "Flying\nActivated abilities of artifacts, creatures, and planeswalkers can't be activated.";
const PITHING_NEEDLE: &str = "As this artifact enters, choose a card name.\nActivated abilities of sources with the chosen name can't be activated unless they're mana abilities.";
const ARCHITECTS_OF_WILL: &str = "When this creature enters, look at the top three cards of target player's library, then put them back in any order.\nCycling {U/B} ({U/B}, Discard this card: Draw a card.)";
const SCRAPHEAP_SCROUNGER: &str = "This creature can't block.\n{1}{B}, Exile another creature card from your graveyard: Return this card from your graveyard to the battlefield.";
const STREET_WRAITH: &str = "Swampwalk (This creature can't be blocked as long as defending player controls a Swamp.)\nCycling—Pay 2 life. (Pay 2 life, Discard this card: Draw a card.)";
const SIMIAN_SPIRIT_GUIDE: &str = "Exile this card from your hand: Add {R}.";
const MILLSTONE: &str = "{2}, {T}: Target player mills two cards.";
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";

/// P0's main phase with `mana` floating and three cards in each library.
fn board(mana: &[ManaType]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let unit = |&color: &ManaType| ManaUnit::new(color, ObjectId(9_999), false, vec![]);
    scenario.with_mana_pool(P0, mana.iter().map(unit).collect());
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island", "Swamp", "Forest"]);
    }
    scenario
}

fn add_karn(scenario: &mut GameScenario) {
    scenario.add_planeswalker_from_oracle(P1, "Karn, the Great Creator", "Karn", 5, KARN);
}

fn add_clarion(scenario: &mut GameScenario) {
    scenario.add_creature_from_oracle(P1, "Clarion Conqueror", 3, 3, CLARION_CONQUEROR);
}

fn add_street_wraith(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Street Wraith", 3, 4, STREET_WRAITH)
        .id()
}

/// The activation of the only activated ability `source` has.
fn activation(runner: &GameRunner, source: ObjectId) -> GameAction {
    let abilities = &runner.state().objects[&source].abilities;
    let activated: Vec<usize> = (0..abilities.len())
        .filter(|&index| abilities[index].kind == AbilityKind::Activated)
        .collect();
    let [ability_index] = activated[..] else {
        panic!("expected one activated ability, got {abilities:#?}");
    };
    GameAction::ActivateAbility {
        source_id: source,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn is_offered(runner: &GameRunner, source: ObjectId) -> bool {
    legal_actions(runner.state()).contains(&activation(runner, source))
}

/// Activates `source`'s ability, which must also be offered.
fn activate_offered(runner: &mut GameRunner, source: ObjectId) {
    let offered = is_offered(runner, source);
    let action = activation(runner, source);
    runner.act(action).expect("the activation must be accepted");
    assert!(offered, "the activation must be offered");
}

/// `source`'s ability is neither offered nor accepted, because it is prohibited.
fn assert_prohibited(runner: &mut GameRunner, source: ObjectId) {
    assert!(!is_offered(runner, source), "must not be offered");
    let action = activation(runner, source);
    let error = runner.act(action).expect_err("must be refused").to_string();
    assert!(error.contains("can't be activated (CR 602.5)"), "{error}");
}

fn assert_priority(runner: &GameRunner, stack: usize) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "unexpected prompt: {:?}",
        state.waiting_for
    );
    assert_eq!(state.stack.len(), stack);
}

/// The one ability on the stack resolves without a prompt.
fn resolve_ability(runner: &mut GameRunner) {
    assert_priority(runner, 1);
    runner.pass_both_players();
    assert_priority(runner, 0);
}

fn zone_of(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

/// Cycles `card` from P0's hand: it is discarded, and P0 draws the top card of the library.
fn assert_cycles(runner: &mut GameRunner, card: ObjectId) {
    let top = runner.state().players[0].library[0];
    activate_offered(runner, card);
    assert_eq!(zone_of(runner, card), Zone::Graveyard);
    resolve_ability(runner);
    assert_eq!(zone_of(runner, top), Zone::Hand);
}

#[test]
fn karn_does_not_stop_cycling_an_artifact_card() {
    let mut scenario = board(&[ManaType::Blue]);
    add_karn(&mut scenario);
    let architects = scenario
        .add_creature_to_hand(P0, "Architects of Will", 3, 3)
        .as_artifact_creature()
        .from_oracle_text(ARCHITECTS_OF_WILL)
        .id();
    let mut runner = scenario.build();

    assert_cycles(&mut runner, architects);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

#[test]
fn karn_does_not_stop_an_artifact_card_in_a_graveyard() {
    let mut scenario = board(&[ManaType::Colorless, ManaType::Black]);
    add_karn(&mut scenario);
    let scrounger = scenario
        .add_creature_to_graveyard(P0, "Scrapheap Scrounger", 3, 2)
        .as_artifact_creature()
        .from_oracle_text(SCRAPHEAP_SCROUNGER)
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let mut runner = scenario.build();

    activate_offered(&mut runner, scrounger);
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::ExileFromZone { .. },
        choices,
        count: 1,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the exile cost, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, &[bears]);
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("exile the other creature card");
    assert_eq!(zone_of(&runner, bears), Zone::Exile);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    resolve_ability(&mut runner);
    assert_eq!(zone_of(&runner, scrounger), Zone::Battlefield);
}

#[test]
fn clarion_conqueror_does_not_stop_cycling_a_creature_card() {
    let mut scenario = board(&[]);
    add_clarion(&mut scenario);
    let wraith = add_street_wraith(&mut scenario);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    assert_cycles(&mut runner, wraith);
    assert_eq!(runner.life(P0), life - 2);
}

/// The same activations on the battlefield stay prohibited, and work without the prohibition.
#[test]
fn permanents_stay_prohibited() {
    for prohibited in [true, false] {
        let mut scenario = board(&[ManaType::Colorless; 2]);
        if prohibited {
            add_karn(&mut scenario);
        }
        let millstone = scenario
            .add_artifact_from_oracle(P0, "Millstone", MILLSTONE)
            .id();
        let mut runner = scenario.build();
        if prohibited {
            assert_prohibited(&mut runner, millstone);
        } else {
            let library = runner.state().players[1].library.len();
            activate_offered(&mut runner, millstone);
            target_p1(&mut runner);
            assert_eq!(runner.state().players[1].library.len(), library - 2);
        }

        let mut scenario = board(&[]);
        if prohibited {
            add_clarion(&mut scenario);
        }
        let sorcerer = scenario
            .add_creature_from_oracle(P0, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
            .id();
        let mut runner = scenario.build();
        if prohibited {
            assert_prohibited(&mut runner, sorcerer);
        } else {
            let life = runner.life(P1);
            activate_offered(&mut runner, sorcerer);
            target_p1(&mut runner);
            assert_eq!(runner.life(P1), life - 1);
        }
    }
}

/// Answers the required target prompt with P1 and resolves the ability.
fn target_p1(runner: &mut GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "expected a target prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 is a legal target");
    resolve_ability(runner);
}

/// CR 109.2c: a named source is stopped in the hand too; another name leaves it alone.
#[test]
fn pithing_needle_reaches_the_hand() {
    for named in ["Street Wraith", "Millstone"] {
        let mut scenario = board(&[ManaType::Colorless]);
        let needle = scenario
            .add_artifact_to_hand_from_oracle(P0, "Pithing Needle", PITHING_NEEDLE)
            .with_mana_cost(ManaCost::generic(1))
            .id();
        let wraith = add_street_wraith(&mut scenario);
        let mut runner = scenario.build();
        // The card names a player may choose from are runtime data.
        runner.state_mut().all_card_names =
            vec!["Street Wraith".to_string(), "Millstone".to_string()].into();

        let outcome = runner.cast(needle).resolve();
        assert!(
            matches!(
                outcome.final_waiting_for(),
                WaitingFor::NamedChoice { player: P0, .. }
            ),
            "expected the card name prompt, got {:?}",
            outcome.final_waiting_for()
        );
        runner
            .act(GameAction::ChooseOption {
                choice: named.to_string(),
            })
            .expect("name a card");
        assert_priority(&runner, 0);
        assert_eq!(zone_of(&runner, needle), Zone::Battlefield);

        if named == "Street Wraith" {
            assert_prohibited(&mut runner, wraith);
            assert_eq!(zone_of(&runner, wraith), Zone::Hand);
        } else {
            assert_cycles(&mut runner, wraith);
        }
    }
}

#[test]
fn clarion_conqueror_does_not_stop_a_mana_ability_in_hand() {
    let mut scenario = board(&[]);
    add_clarion(&mut scenario);
    let guide = scenario
        .add_creature_to_hand_from_oracle(P0, "Simian Spirit Guide", 2, 2, SIMIAN_SPIRIT_GUIDE)
        .id();
    let mut runner = scenario.build();

    activate_offered(&mut runner, guide);
    assert_priority(&runner, 0);
    assert_eq!(zone_of(&runner, guide), Zone::Exile);
    let pool = &runner.state().players[0].mana_pool;
    assert_eq!((pool.total(), pool.count_color(ManaType::Red)), (1, 1));
}
