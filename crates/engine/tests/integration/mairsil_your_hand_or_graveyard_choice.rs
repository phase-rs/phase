//! "<type A> or <type B> card from your hand or graveyard" offers the
//! controller's own cards from both zones and nobody else's.
//!
//! Mairsil, the Pretender's enters trigger scanned every player's hand and never
//! looked in the graveyard. Danitha, Benalia's Hope lost the zones altogether,
//! because the constraint was not applied to the legs of a type union. Nissa of
//! Shadowed Boughs prints the origin after the destination, which was not read.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::parse_mtgjson_mana_cost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const MAIRSIL: &str = "When Mairsil enters, you may exile an artifact or creature card from your hand or graveyard and put a cage counter on it.\nMairsil has all activated abilities of all cards you own in exile with cage counters on them. You may activate each of those abilities only once each turn.";
const DANITHA: &str = "First strike, vigilance, lifelink\nWhen Danitha enters, you may put an Aura or Equipment card from your hand or graveyard onto the battlefield attached to Danitha.";
const NISSA: &str = "Landfall — Whenever a land you control enters, put a loyalty counter on Nissa.\n[+1]: Untap target land you control. You may have it become a 3/3 Elemental creature with haste and menace until end of turn. It's still a land.\n[−5]: You may put a creature card with mana value less than or equal to the number of lands you control onto the battlefield from your hand or graveyard with two +1/+1 counters on it.";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const VULSHOK_MORNINGSTAR: &str = "Equipped creature gets +2/+2.\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)";
const LIGHTNING_GREAVES: &str = "Equipped creature has haste and shroud. (It can't be the target of spells or abilities.)\nEquip {0}";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";

/// Accept the open "you may", which must be P0's.
fn accept(runner: &mut GameRunner) {
    let WaitingFor::OptionalEffectChoice { player, .. } = &runner.state().waiting_for else {
        panic!(
            "the ability must offer its option, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the option");
}

/// The sorted candidates of the open zone choice, which must be P0's.
fn offered(runner: &GameRunner) -> Vec<ObjectId> {
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the hand/graveyard choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let mut cards = cards.clone();
    cards.sort();
    cards
}

fn sorted<const N: usize>(mut ids: [ObjectId; N]) -> Vec<ObjectId> {
    ids.sort();
    ids.to_vec()
}

fn pick(runner: &mut GameRunner, card: ObjectId) {
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("an offered card is a legal pick");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn mairsil_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Mairsil, the Pretender", 4, 4, MAIRSIL)
        .as_legendary()
        .id()
}

/// CR 109.5 + CR 608.2d: "your" covers both zones, and only the controller's.
#[test]
fn mairsil_offers_only_your_hand_and_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mairsil = mairsil_in_hand(&mut scenario);
    let hand_creature = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let graveyard_artifact = scenario
        .add_artifact_to_graveyard(P0, "Sol Ring")
        .from_oracle_text(SOL_RING)
        .id();
    let graveyard_creature = scenario
        .add_creature_to_graveyard(P0, "Runeclaw Bear", 2, 2)
        .id();
    scenario.add_land_to_graveyard(P0, "Forest");
    let opposing_hand = scenario
        .add_creature_to_hand(P1, "Balduvian Bears", 2, 2)
        .id();
    let opposing_graveyard = scenario
        .add_artifact_to_graveyard(P1, "Mind Stone")
        .from_oracle_text(MIND_STONE)
        .id();
    let mut runner = scenario.build();

    runner.cast(mairsil).commit().stop_at_optional().resolve();
    accept(&mut runner);
    assert_eq!(
        offered(&runner),
        sorted([hand_creature, graveyard_artifact, graveyard_creature])
    );
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![opposing_hand],
            })
            .is_err(),
        "an opponent's card is never a legal pick"
    );
    pick(&mut runner, graveyard_artifact);

    assert_eq!(zone(&runner, graveyard_artifact), Zone::Exile);
    assert_eq!(zone(&runner, hand_creature), Zone::Hand);
    assert_eq!(zone(&runner, graveyard_creature), Zone::Graveyard);
    assert_eq!(zone(&runner, opposing_hand), Zone::Hand);
    assert_eq!(zone(&runner, opposing_graveyard), Zone::Graveyard);
}

/// With no card of your own the opponent's only creature card stays put. The
/// second pass gives you one, proving that the same driver does exile a card.
#[test]
fn mairsil_never_exiles_an_opponents_card() {
    for own_card in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mairsil = mairsil_in_hand(&mut scenario);
        let own = own_card.then(|| {
            scenario
                .add_creature_to_graveyard(P0, "Runeclaw Bear", 2, 2)
                .id()
        });
        let opposing = scenario
            .add_creature_to_hand(P1, "Balduvian Bears", 2, 2)
            .id();
        let mut runner = scenario.build();

        runner.cast(mairsil).accept_optional().resolve();
        runner.advance_until_stack_empty();

        assert_eq!(zone(&runner, mairsil), Zone::Battlefield);
        assert_eq!(zone(&runner, opposing), Zone::Hand, "own card: {own_card}");
        if let Some(own) = own {
            assert_eq!(zone(&runner, own), Zone::Exile);
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

/// CR 109.5 + CR 608.2d: the put verb scopes every leg of a type union too.
#[test]
fn danitha_offers_only_your_hand_and_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let danitha = scenario
        .add_creature_to_hand_from_oracle(P0, "Danitha, Benalia's Hope", 4, 4, DANITHA)
        .as_legendary()
        .id();
    let mut graveyard_equipment = |player, name, text| {
        scenario
            .add_artifact_to_graveyard(player, name)
            .from_oracle_text_with_keywords(&["Equip"], text)
            .with_subtypes(vec!["Equipment"])
            .id()
    };
    let greaves = graveyard_equipment(P0, "Lightning Greaves", LIGHTNING_GREAVES);
    let morningstar = graveyard_equipment(P0, "Vulshok Morningstar", VULSHOK_MORNINGSTAR);
    let opposing = graveyard_equipment(P1, "Bonesplitter", BONESPLITTER);
    let in_hand = scenario
        .add_creature_to_hand(P0, "Bonesplitter", 0, 0)
        .from_oracle_text_with_keywords(&["Equip"], BONESPLITTER)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .id();
    scenario
        .add_artifact_to_graveyard(P0, "Sol Ring")
        .from_oracle_text(SOL_RING);
    let mut runner = scenario.build();

    runner.cast(danitha).commit().stop_at_optional().resolve();
    accept(&mut runner);
    assert_eq!(offered(&runner), sorted([greaves, morningstar, in_hand]));
    pick(&mut runner, greaves);

    assert_eq!(zone(&runner, greaves), Zone::Battlefield);
    assert_eq!(zone(&runner, morningstar), Zone::Graveyard);
    assert_eq!(zone(&runner, in_hand), Zone::Hand);
    assert_eq!(zone(&runner, opposing), Zone::Graveyard);
}

/// CR 109.5 + CR 608.2d: the origin is read when it follows the destination, and
/// the mana value limit still applies.
#[test]
fn nissa_offers_only_your_hand_and_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nissa = scenario
        .add_planeswalker_from_oracle(P0, "Nissa of Shadowed Boughs", "Nissa", 6, NISSA)
        .id();
    scenario.add_land(P0, "Forest");
    scenario.add_land(P0, "Forest");
    let two = || parse_mtgjson_mana_cost("{1}{G}");
    let in_hand = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(two())
        .id();
    let in_graveyard = scenario
        .add_creature_to_graveyard(P0, "Runeclaw Bear", 2, 2)
        .with_mana_cost(two())
        .id();
    scenario
        .add_creature_to_graveyard(P0, "Centaur Courser", 3, 3)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"));
    let opposing_hand = scenario
        .add_creature_to_hand(P1, "Balduvian Bears", 2, 2)
        .with_mana_cost(two())
        .id();
    let opposing_graveyard = scenario
        .add_creature_to_graveyard(P1, "Forest Bear", 2, 2)
        .with_mana_cost(two())
        .id();
    let mut runner = scenario.build();

    runner.activate(nissa, 1).stop_at_optional().resolve();
    accept(&mut runner);
    assert_eq!(offered(&runner), sorted([in_hand, in_graveyard]));
    pick(&mut runner, in_graveyard);

    assert_eq!(zone(&runner, in_graveyard), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&in_graveyard]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );
    assert_eq!(zone(&runner, in_hand), Zone::Hand);
    assert_eq!(zone(&runner, opposing_hand), Zone::Hand);
    assert_eq!(zone(&runner, opposing_graveyard), Zone::Graveyard);
}
