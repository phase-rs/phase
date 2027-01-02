//! A spell with two evoke, blitz, freerunning, emerge, prowl or spectacle costs is offered
//! for each of them, and the cast pays the one the player picks. In each pair one cost is
//! printed on the card and the second is given to it.
//!
//! CR 113.2c: "If an object has multiple instances of the same ability, each instance
//! functions independently." CR 601.2b + CR 118.9a: one alternative cost applies, and the
//! caster announces which. CR 702.152b: "If a spell has multiple instances of blitz, only
//! one may be used to cast that spell."

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityCost;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, CastingVariant, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const HENZIE: &str = "Each creature spell you cast with mana value 4 or greater has blitz. The blitz cost is equal to its mana cost. (You may choose to cast that spell for its blitz cost. If you do, it gains haste and \"When this creature dies, draw a card.\" Sacrifice it at the beginning of the next end step.)\nBlitz costs you pay cost {1} less for each time you've cast your commander from the command zone this game.";

const HERIGAST: &str = "Emerge {6}{R}{R} (You may cast this spell by sacrificing a creature and paying the emerge cost reduced by that creature's mana value.)\nWhen you cast this spell, you may exile your hand. If you do, draw three cards.\nFlying\nEach creature spell you cast has emerge. The emerge cost is equal to its mana cost.";

const BROTHERHOOD_AMBUSHERS: &str = "Freerunning {3}{B} (You may cast this spell for its freerunning cost if you dealt combat damage to a player this turn with an Assassin or commander.)";

/// A mana cost written as its generic part and its colored letters.
fn cost(generic: u32, colors: &str) -> ManaCost {
    let shards = colors
        .chars()
        .map(|letter| match letter {
            'W' => ManaCostShard::White,
            'U' => ManaCostShard::Blue,
            'B' => ManaCostShard::Black,
            'R' => ManaCostShard::Red,
            'G' => ManaCostShard::Green,
            other => panic!("no mana letter {other}"),
        })
        .collect();
    ManaCost::Cost { shards, generic }
}

fn fund(runner: &mut GameRunner, mana: &str) {
    for letter in mana.chars() {
        let color = match letter {
            'W' => ManaType::White,
            'U' => ManaType::Blue,
            'B' => ManaType::Black,
            'R' => ManaType::Red,
            'G' => ManaType::Green,
            'C' => ManaType::Colorless,
            other => panic!("no mana letter {other}"),
        };
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            color,
            ObjectId(0),
            false,
            vec![],
        ));
    }
}

fn floating(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// A scenario in P0's main phase, with cards to draw in both libraries.
fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    scenario.with_life(P1, 40);
    for player in [P0, P1] {
        for _ in 0..8 {
            scenario.add_card_to_library_top(player, "Filler");
        }
    }
    scenario
}

fn build(scenario: GameScenario) -> Option<GameRunner> {
    let db = load_db()?;
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    Some(runner)
}

/// Announce `card` from wherever it is; the client may only do so if it is a legal action.
fn announce(runner: &mut GameRunner, card: ObjectId) {
    let action = GameAction::CastSpell {
        object_id: card,
        card_id: runner.state().objects[&card].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(
        legal_actions(runner.state()).iter().any(
            |legal| matches!(legal, GameAction::CastSpell { object_id, .. } if *object_id == card)
        ),
        "the cast is a legal action"
    );
    runner.act(action).expect("the cast is accepted");
}

/// The casting menu on screen: each option's method and mana cost.
fn menu(runner: &GameRunner) -> Vec<(CastingVariant, ManaCost)> {
    let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
        panic!("no casting menu: {:?}", runner.state().waiting_for);
    };
    options
        .iter()
        .map(|option| (option.variant, option.mana_cost.clone()))
        .collect()
}

fn pick(runner: &mut GameRunner, wanted: (CastingVariant, ManaCost)) {
    let menu = menu(runner);
    let index = menu
        .iter()
        .position(|option| *option == wanted)
        .unwrap_or_else(|| panic!("{wanted:?} is not in {menu:?}"));
    runner
        .act(GameAction::ChooseCastingVariant { index })
        .expect("the offered option is accepted");
}

fn save_and_load(runner: &GameRunner) -> GameRunner {
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the game is saved");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the save is read")
        .into_game_state()
        .expect("the save is restored");
    GameRunner::from_state(restored)
}

/// P0 attacks P1 with `attacker`, which connects, and the postcombat main phase begins.
fn connect(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attack is declared");
    for _ in 0..40 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().phase == Phase::PostCombatMain => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("priority");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("the postcombat main phase didn't begin");
}

// ---------------------------------------------------------------------------
// Evoke: Ashling, the Limitless gives Mulldrifter (evoke {2}{U}) evoke {4}.
// ---------------------------------------------------------------------------

fn mulldrifter_with_ashling(mana: &str) -> Option<(GameRunner, ObjectId)> {
    let db = load_db()?;
    let mut scenario = main_phase();
    scenario.add_real_card(P0, "Ashling, the Limitless", Zone::Battlefield, db);
    let mulldrifter = scenario.add_real_card(P0, "Mulldrifter", Zone::Hand, db);
    let mut runner = build(scenario)?;
    fund(&mut runner, mana);
    Some((runner, mulldrifter))
}

#[test]
fn each_evoke_cost_is_offered_and_paid() {
    for (variant, mana_cost, left, after) in [
        (CastingVariant::Normal, cost(4, "U"), 1, Zone::Battlefield),
        (CastingVariant::Evoke, cost(2, "U"), 3, Zone::Graveyard),
        (CastingVariant::Evoke, cost(4, ""), 2, Zone::Graveyard),
    ] {
        let Some((mut runner, mulldrifter)) = mulldrifter_with_ashling("UUUUUU") else {
            return;
        };
        announce(&mut runner, mulldrifter);
        assert_eq!(
            menu(&runner),
            [
                (CastingVariant::Normal, cost(4, "U")),
                (CastingVariant::Evoke, cost(2, "U")),
                (CastingVariant::Evoke, cost(4, "")),
            ]
        );
        pick(&mut runner, (variant, mana_cost));
        assert_eq!(floating(&runner), left);
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, mulldrifter), after);
    }
}

/// Four colorless mana pays only the granted {4}, so the cast goes ahead with it.
#[test]
fn the_granted_evoke_cost_is_paid_when_it_is_the_only_payable_one() {
    let Some((mut runner, mulldrifter)) = mulldrifter_with_ashling("CCCC") else {
        return;
    };
    announce(&mut runner, mulldrifter);
    assert_eq!(zone(&runner, mulldrifter), Zone::Stack);
    assert_eq!(floating(&runner), 0);
    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, mulldrifter), Zone::Graveyard);
}

/// A game saved at the earlier two-way prompt, which showed only evoke {2}{U}, comes back
/// at the menu of all three costs: "the alternative cost" no longer names one.
#[test]
fn a_game_saved_at_the_two_way_evoke_prompt_is_restored_at_the_menu() {
    let Some((mut runner, mulldrifter)) = mulldrifter_with_ashling("UUUUUU") else {
        return;
    };
    let card_id = runner.state().objects[&mulldrifter].card_id;
    runner.state_mut().waiting_for = WaitingFor::AlternativeCastChoice {
        player: P0,
        object_id: mulldrifter,
        card_id,
        payment_mode: CastPaymentMode::Auto,
        keyword: AlternativeCastKeyword::Evoke,
        normal_cost: cost(4, "U"),
        alternative_cost: Some(cost(2, "U")),
        alternative_additional_cost: None,
        alternative_additional_cost_description: None,
        resolution_cost: None,
    };
    let mut runner = save_and_load(&runner);
    assert_eq!(menu(&runner).len(), 3);
    pick(&mut runner, (CastingVariant::Evoke, cost(4, "")));
    assert_eq!(floating(&runner), 2);
}

// ---------------------------------------------------------------------------
// Blitz: Henzie "Toolbox" Torre gives a creature spell blitz for its mana cost.
// ---------------------------------------------------------------------------

fn with_henzie(
    spell: &str,
    from: Zone,
    hand: &[&str],
    mana: &str,
) -> Option<(GameRunner, ObjectId)> {
    let db = load_db()?;
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(P0, "Henzie \"Toolbox\" Torre", 3, 3, HENZIE);
    let card = scenario.add_real_card(P0, spell, from, db);
    for name in hand {
        scenario.add_card_to_hand(P0, name);
    }
    let mut runner = build(scenario)?;
    fund(&mut runner, mana);
    Some((runner, card))
}

/// Caldaia Guardian {3}{G} has blitz {2}{G}, and blitz {3}{G} from Henzie.
#[test]
fn each_blitz_cost_is_offered_and_paid() {
    for (variant, mana_cost, left) in [
        (CastingVariant::Normal, cost(3, "G"), 2),
        (CastingVariant::Blitz, cost(2, "G"), 3),
        (CastingVariant::Blitz, cost(3, "G"), 2),
    ] {
        let Some((mut runner, guardian)) =
            with_henzie("Caldaia Guardian", Zone::Hand, &[], "GGGGGG")
        else {
            return;
        };
        announce(&mut runner, guardian);
        assert_eq!(
            menu(&runner),
            [
                (CastingVariant::Normal, cost(3, "G")),
                (CastingVariant::Blitz, cost(2, "G")),
                (CastingVariant::Blitz, cost(3, "G")),
            ]
        );
        pick(&mut runner, (variant, mana_cost));
        assert_eq!(floating(&runner), left);
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, guardian), Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&guardian].has_keyword(&Keyword::Haste),
            variant == CastingVariant::Blitz
        );
    }
}

/// Three mana pays only the printed {2}{G}, which Henzie's blitz used to replace.
#[test]
fn the_printed_blitz_cost_survives_a_granted_one() {
    let Some((mut runner, guardian)) = with_henzie("Caldaia Guardian", Zone::Hand, &[], "GGG")
    else {
        return;
    };
    announce(&mut runner, guardian);
    assert_eq!(floating(&runner), 0);
    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, guardian), Zone::Battlefield);
}

/// Sabin, Master Monk, {4}{R}: "You may cast this card from your graveyard using its blitz
/// ability." The printed blitz {2}{R}{R} discards a card and Henzie's {4}{R} does not. The
/// permission never allows the printed mana cost.
#[test]
fn each_blitz_cost_is_offered_from_the_graveyard_and_owes_only_its_own_discard() {
    for (mana_cost, left, hand) in [(cost(2, "RR"), 1, 0), (cost(4, "R"), 0, 1)] {
        let Some((mut runner, sabin)) = with_henzie(
            "Sabin, Master Monk",
            Zone::Graveyard,
            &["Spare Card"],
            "RRRRR",
        ) else {
            return;
        };
        announce(&mut runner, sabin);
        assert_eq!(
            menu(&runner),
            [
                (CastingVariant::Blitz, cost(2, "RR")),
                (CastingVariant::Blitz, cost(4, "R")),
            ]
        );
        pick(&mut runner, (CastingVariant::Blitz, mana_cost));
        if let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for {
            let cards = choices.clone();
            runner
                .act(GameAction::SelectCards { cards })
                .expect("the discard is paid");
        }
        assert_eq!(zone(&runner, sabin), Zone::Stack);
        assert_eq!(floating(&runner), left);
        assert_eq!(runner.state().players[0].hand.len(), hand);
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, sabin), Zone::Battlefield);
    }
}

/// Muldrotha, the Gravetide lets Caldaia Guardian be cast from the graveyard for its mana
/// cost or for blitz. A game saved at the two-way prompt, which showed one blitz cost, comes
/// back at the menu of both.
#[test]
fn a_game_saved_at_the_two_way_blitz_prompt_of_a_graveyard_card_is_restored_at_the_menu() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(P0, "Henzie \"Toolbox\" Torre", 3, 3, HENZIE);
    scenario.add_real_card(P0, "Muldrotha, the Gravetide", Zone::Battlefield, db);
    let guardian = scenario.add_real_card(P0, "Caldaia Guardian", Zone::Graveyard, db);
    let Some(mut runner) = build(scenario) else {
        return;
    };
    fund(&mut runner, "GGGG");
    let card_id = runner.state().objects[&guardian].card_id;
    runner.state_mut().waiting_for = WaitingFor::AlternativeCastChoice {
        player: P0,
        object_id: guardian,
        card_id,
        payment_mode: CastPaymentMode::Auto,
        keyword: AlternativeCastKeyword::Blitz,
        normal_cost: cost(3, "G"),
        alternative_cost: Some(cost(3, "G")),
        alternative_additional_cost: None,
        alternative_additional_cost_description: None,
        resolution_cost: None,
    };
    let mut runner = save_and_load(&runner);
    let blitz_costs: Vec<_> = menu(&runner)
        .into_iter()
        .filter(|(variant, _)| *variant == CastingVariant::Blitz)
        .map(|(_, mana_cost)| mana_cost)
        .collect();
    assert_eq!(blitz_costs, [cost(2, "G"), cost(3, "G")]);
    pick(&mut runner, (CastingVariant::Blitz, cost(2, "G")));
    assert_eq!(zone(&runner, guardian), Zone::Stack);
    assert_eq!(floating(&runner), 1);
}

// ---------------------------------------------------------------------------
// Freerunning: Ezio Auditore da Firenze gives Assassin spells freerunning {B}{B}.
// ---------------------------------------------------------------------------

/// Brotherhood Ambushers {4}{B} has freerunning {3}{B}.
#[test]
fn each_freerunning_cost_is_offered_and_paid() {
    for (mana_cost, left) in [(cost(3, "B"), 0), (cost(0, "BB"), 2)] {
        let Some(db) = load_db() else {
            return;
        };
        let mut scenario = main_phase();
        let ezio = scenario.add_real_card(P0, "Ezio Auditore da Firenze", Zone::Battlefield, db);
        let ambushers = scenario
            .add_creature_to_hand(P0, "Brotherhood Ambushers", 5, 4)
            .from_oracle_text_with_keywords(&["freerunning:{3}{B}"], BROTHERHOOD_AMBUSHERS)
            .with_mana_cost(cost(4, "B"))
            .with_subtypes(vec!["Human", "Assassin"])
            .with_color(vec![ManaColor::Black])
            .id();
        let Some(mut runner) = build(scenario) else {
            return;
        };
        connect(&mut runner, ezio);
        fund(&mut runner, "BBBB");
        announce(&mut runner, ambushers);
        assert_eq!(
            menu(&runner),
            [
                (CastingVariant::Freerunning, cost(3, "B")),
                (CastingVariant::Freerunning, cost(0, "BB")),
            ]
        );
        pick(&mut runner, (CastingVariant::Freerunning, mana_cost));
        assert_eq!(floating(&runner), left);
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, ambushers), Zone::Battlefield);
    }
}

/// CR 118.9b: freerunning is optional, so Royal Assassin {1}{B}{B} under Ezio can still be
/// cast for its mana cost after an Assassin connects.
#[test]
fn one_freerunning_cost_leaves_the_mana_cost_on_offer() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = main_phase();
    let ezio = scenario.add_real_card(P0, "Ezio Auditore da Firenze", Zone::Battlefield, db);
    let assassin = scenario.add_real_card(P0, "Royal Assassin", Zone::Hand, db);
    let Some(mut runner) = build(scenario) else {
        return;
    };
    connect(&mut runner, ezio);
    fund(&mut runner, "BBB");
    announce(&mut runner, assassin);
    assert_eq!(
        menu(&runner),
        [
            (CastingVariant::Normal, cost(1, "BB")),
            (CastingVariant::Freerunning, cost(0, "BB")),
        ]
    );
    pick(&mut runner, (CastingVariant::Normal, cost(1, "BB")));
    assert_eq!(floating(&runner), 0);
}

// ---------------------------------------------------------------------------
// Prowl: Hunting Velociraptor gives Dinosaur spells prowl {2}{R}.
// ---------------------------------------------------------------------------

/// Latchkey Faerie {3}{U} has prowl {2}{U}. No card has prowl and is a Dinosaur, and the
/// engine doesn't yet read a type an effect gives to a card in hand (Arcane Adaptation)
/// for a grant to "spells you cast", so the test adds the type to the card.
#[test]
fn each_prowl_cost_is_offered_and_paid() {
    for (mana_cost, blue_left) in [(cost(2, "U"), 0), (cost(2, "R"), 1)] {
        let Some(db) = load_db() else {
            return;
        };
        let mut scenario = main_phase();
        let raptor = scenario.add_real_card(P0, "Hunting Velociraptor", Zone::Battlefield, db);
        let faerie = scenario.add_real_card(P0, "Latchkey Faerie", Zone::Hand, db);
        let Some(mut runner) = build(scenario) else {
            return;
        };
        let card = runner.state_mut().objects.get_mut(&faerie).unwrap();
        for types in [&mut card.card_types, &mut card.base_card_types] {
            types.subtypes.push("Dinosaur".to_string());
        }
        connect(&mut runner, raptor);
        fund(&mut runner, "URCC");
        announce(&mut runner, faerie);
        assert_eq!(
            menu(&runner),
            [
                (CastingVariant::Normal, cost(3, "U")),
                (CastingVariant::Prowl, cost(2, "U")),
                (CastingVariant::Prowl, cost(2, "R")),
            ]
        );
        pick(&mut runner, (CastingVariant::Prowl, mana_cost));
        assert_eq!(floating(&runner), 1);
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Blue),
            blue_left,
            "the other cost's color is left"
        );
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, faerie), Zone::Battlefield);
    }
}

// ---------------------------------------------------------------------------
// Spectacle: only Falko, Showoff Pilot gives a card in hand spectacle.
// ---------------------------------------------------------------------------

/// Spawn of Mayhem {2}{B}{B} has spectacle {1}{B}{B}, and would have {B}{B} from Falko
/// (its mana cost minus {2}). The parser doesn't read Falko's ability yet, so the test
/// gives the card the second instance.
#[test]
fn each_spectacle_cost_is_offered_and_paid() {
    for (mana_cost, left) in [(cost(1, "BB"), 0), (cost(0, "BB"), 1)] {
        let Some(db) = load_db() else {
            return;
        };
        let mut scenario = main_phase();
        let attacker = scenario.add_creature(P0, "Attacker", 3, 3).id();
        let spawn = scenario.add_real_card(P0, "Spawn of Mayhem", Zone::Hand, db);
        let Some(mut runner) = build(scenario) else {
            return;
        };
        let card = runner.state_mut().objects.get_mut(&spawn).unwrap();
        for keywords in [&mut card.keywords, &mut card.base_keywords] {
            keywords.push(Keyword::Spectacle(cost(0, "BB")));
        }
        connect(&mut runner, attacker);
        fund(&mut runner, "BBB");
        announce(&mut runner, spawn);
        assert_eq!(
            menu(&runner),
            [
                (CastingVariant::Spectacle, cost(1, "BB")),
                (CastingVariant::Spectacle, cost(0, "BB")),
            ]
        );
        pick(&mut runner, (CastingVariant::Spectacle, mana_cost));
        assert_eq!(floating(&runner), left);
        runner.advance_until_stack_empty();
        assert_eq!(zone(&runner, spawn), Zone::Battlefield);
    }
}

// ---------------------------------------------------------------------------
// Emerge: Herigast, Erupting Nullkite gives a creature spell emerge for its mana cost.
// ---------------------------------------------------------------------------

/// Crabomination {4}{B}{B} has emerge from artifact {5}{B}{B}, and emerge {4}{B}{B}, which
/// sacrifices a creature, from Herigast (CR 702.119a-b). Each cost takes only its own kind
/// of permanent, and either permanent here has mana value 2.
#[test]
fn each_emerge_cost_is_offered_and_sacrifices_its_own_kind_of_permanent() {
    for from_artifact in [true, false] {
        let Some(db) = load_db() else {
            return;
        };
        let mut scenario = main_phase();
        scenario.add_creature_from_oracle(P0, "Herigast, Erupting Nullkite", 6, 6, HERIGAST);
        let stone = scenario.add_real_card(P0, "Mind Stone", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let crab = scenario.add_real_card(P0, "Crabomination", Zone::Hand, db);
        let Some(mut runner) = build(scenario) else {
            return;
        };
        // Mind Stone is tapped, so that it isn't a sixth mana.
        runner.state_mut().objects.get_mut(&stone).unwrap().tapped = true;
        fund(&mut runner, "BBBBB");
        announce(&mut runner, crab);
        assert_eq!(
            menu(&runner),
            [
                (CastingVariant::Emerge, cost(5, "BB")),
                (CastingVariant::Emerge, cost(4, "BB")),
            ]
        );
        let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
            unreachable!("the menu is on screen");
        };
        assert!(options
            .iter()
            .all(|option| matches!(option.additional_cost, Some(AbilityCost::Sacrifice(_)))));

        let (mana_cost, sacrificed, kept, left) = if from_artifact {
            (cost(5, "BB"), stone, bears, 0)
        } else {
            (cost(4, "BB"), bears, stone, 1)
        };
        pick(&mut runner, (CastingVariant::Emerge, mana_cost));
        let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for else {
            panic!("no sacrifice: {:?}", runner.state().waiting_for);
        };
        assert!(choices.contains(&sacrificed), "{choices:?}");
        assert!(!choices.contains(&kept), "{choices:?}");
        runner
            .act(GameAction::SelectCards {
                cards: vec![sacrificed],
            })
            .expect("the sacrifice is paid");
        assert_eq!(zone(&runner, crab), Zone::Stack);
        assert_eq!(zone(&runner, sacrificed), Zone::Graveyard);
        assert_eq!(zone(&runner, kept), Zone::Battlefield);
        assert_eq!(floating(&runner), left);
    }
}

/// CR 118.6: Asmoranomardicadaistinaculdacar has no mana cost, so the emerge cost Herigast
/// gives it can't be paid. Its own {B/R}, after a discard, still casts it, and no creature is
/// sacrificed.
#[test]
fn an_emerge_cost_equal_to_a_missing_mana_cost_is_not_payable() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = main_phase();
    let herigast =
        scenario.add_creature_from_oracle(P0, "Herigast, Erupting Nullkite", 6, 6, HERIGAST);
    let herigast = herigast.id();
    let study = scenario.add_real_card(P0, "Careful Study", Zone::Hand, db);
    let asmor = scenario.add_real_card(P0, "Asmoranomardicadaistinaculdacar", Zone::Hand, db);
    let spares = [
        scenario.add_card_to_hand(P0, "Spare"),
        scenario.add_card_to_hand(P0, "Spare"),
    ];
    let Some(mut runner) = build(scenario) else {
        return;
    };
    let castable = |runner: &GameRunner| {
        legal_actions(runner.state()).iter().any(
            |legal| matches!(legal, GameAction::CastSpell { object_id, .. } if *object_id == asmor),
        )
    };
    fund(&mut runner, "U");
    assert!(!castable(&runner), "nothing was discarded yet");
    announce(&mut runner, study);
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.act(GameAction::PassPriority).expect("priority");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DiscardChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::SelectCards {
            cards: spares.to_vec(),
        })
        .expect("the cards are discarded");
    runner.advance_until_stack_empty();
    assert!(!castable(&runner), "no mana for {{B/R}}");
    fund(&mut runner, "B");
    announce(&mut runner, asmor);
    assert_eq!(zone(&runner, asmor), Zone::Stack);
    assert_eq!(zone(&runner, herigast), Zone::Battlefield);
    assert_eq!(floating(&runner), 0);
}

/// Primal Prayers: "You may cast creature spells with mana value 3 or less by paying {E}
/// rather than paying their mana costs." With no mana for Grizzly Bears {1}{G}, the emerge
/// cost from Herigast and the {E} are both payable, so the caster chooses (CR 118.9a).
#[test]
fn emerge_does_not_hide_another_payable_cost() {
    for emerge in [true, false] {
        let Some(db) = load_db() else {
            return;
        };
        let mut scenario = main_phase();
        let herigast = scenario
            .add_creature_from_oracle(P0, "Herigast, Erupting Nullkite", 6, 6, HERIGAST)
            .with_mana_cost(cost(9, ""))
            .id();
        scenario.add_real_card(P0, "Primal Prayers", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
        let Some(mut runner) = build(scenario) else {
            return;
        };
        runner.state_mut().players[0].energy = 1;
        fund(&mut runner, "G");
        announce(&mut runner, bears);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::AlternativeCastChoice {
                    keyword: AlternativeCastKeyword::Emerge,
                    ..
                }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: if emerge {
                    AlternativeCastDecision::Alternative
                } else {
                    AlternativeCastDecision::Normal
                },
            })
            .expect("the choice is accepted");
        if emerge {
            runner
                .act(GameAction::SelectCards {
                    cards: vec![herigast],
                })
                .expect("the sacrifice is paid");
        } else {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalCostChoice { .. }
            ));
            runner
                .act(GameAction::DecideOptionalCost { index: 0 })
                .expect("the energy is paid");
        }
        assert_eq!(zone(&runner, bears), Zone::Stack);
        let (herigast_zone, energy, left) = if emerge {
            (Zone::Graveyard, 1, 0)
        } else {
            (Zone::Battlefield, 0, 1)
        };
        assert_eq!(zone(&runner, herigast), herigast_zone);
        assert_eq!(runner.state().players[0].energy, energy);
        assert_eq!(floating(&runner), left);
    }
}

/// Herigast (mana value 9) in play, with `others` on the battlefield and `spell` in hand.
fn with_herigast(spell: &str, others: &[&str], mana: &str) -> Option<(GameRunner, Vec<ObjectId>)> {
    let db = load_db()?;
    let mut scenario = main_phase();
    let herigast = scenario
        .add_creature_from_oracle(P0, "Herigast, Erupting Nullkite", 6, 6, HERIGAST)
        .with_mana_cost(cost(9, ""))
        .id();
    let mut ids = vec![scenario.add_real_card(P0, spell, Zone::Hand, db), herigast];
    for name in others {
        ids.push(scenario.add_real_card(P0, name, Zone::Battlefield, db));
    }
    let mut runner = build(scenario)?;
    fund(&mut runner, mana);
    Some((runner, ids))
}

/// CR 702.119a + CR 107.3a: Walking Ballista {X}{X} with emerge {X}{X}. Sacrificing Colossal
/// Dreadmaw (mana value 6) pays for six of it, so two mana are enough for X = 4.
#[test]
fn the_sacrificed_creature_counts_toward_the_largest_x() {
    let Some((mut runner, ids)) = with_herigast("Walking Ballista", &["Colossal Dreadmaw"], "CC")
    else {
        return;
    };
    let (ballista, dreadmaw) = (ids[0], ids[2]);
    announce(&mut runner, ballista);
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("emerge is chosen");
    runner
        .act(GameAction::SelectCards {
            cards: vec![dreadmaw],
        })
        .expect("the sacrifice is chosen");
    let WaitingFor::ChooseXValue { max, .. } = runner.state().waiting_for else {
        panic!("no X prompt: {:?}", runner.state().waiting_for);
    };
    assert_eq!(max, 4);
    runner
        .act(GameAction::ChooseX { value: 4 })
        .expect("X is accepted");
    assert_eq!(zone(&runner, dreadmaw), Zone::Graveyard);
    assert_eq!(floating(&runner), 0);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&ballista].power(Reader::Outside),
        Some(4)
    );
}

/// Arbiter of Woe {4}{B}{B}: "As an additional cost to cast this spell, sacrifice a creature."
/// With {B}{B} only emerge can pay for it, and that takes a second creature (CR 118.9d).
#[test]
fn emerge_is_offered_only_if_the_additional_cost_can_be_paid_beside_it() {
    for others in [&[][..], &["Grizzly Bears"][..]] {
        let Some((mut runner, ids)) = with_herigast("Arbiter of Woe", others, "BB") else {
            return;
        };
        let (arbiter, herigast) = (ids[0], ids[1]);
        let offered = legal_actions(runner.state()).iter().any(
            |legal| matches!(legal, GameAction::CastSpell { object_id, .. } if *object_id == arbiter),
        );
        assert_eq!(offered, !others.is_empty());
        if others.is_empty() {
            continue;
        }
        announce(&mut runner, arbiter);
        for creature in [herigast, ids[2]] {
            let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for else {
                panic!("no sacrifice: {:?}", runner.state().waiting_for);
            };
            assert!(choices.contains(&creature), "{choices:?}");
            runner
                .act(GameAction::SelectCards {
                    cards: vec![creature],
                })
                .expect("the sacrifice is chosen");
        }
        assert_eq!(zone(&runner, arbiter), Zone::Stack);
        for creature in [herigast, ids[2]] {
            assert_eq!(zone(&runner, creature), Zone::Graveyard);
        }
        assert_eq!(floating(&runner), 0);
    }
}

/// Solitude's printed evoke exiles a white card, and Ashling gives it evoke {4}. With both
/// payable, the evoke the AI considers is the one that costs only mana.
#[test]
fn the_ai_considers_the_evoke_cost_that_gives_up_least() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = main_phase();
    scenario.add_real_card(P0, "Ashling, the Limitless", Zone::Battlefield, db);
    let solitude = scenario.add_real_card(P0, "Solitude", Zone::Hand, db);
    scenario.add_real_card(P0, "Solitude", Zone::Hand, db);
    let Some(mut runner) = build(scenario) else {
        return;
    };
    fund(&mut runner, "WWWWW");
    announce(&mut runner, solitude);
    let menu = menu(&runner);
    let granted = menu
        .iter()
        .position(|option| *option == (CastingVariant::Evoke, cost(4, "")))
        .expect("the granted evoke is offered");
    assert_eq!(
        menu.iter()
            .filter(|(variant, _)| *variant == CastingVariant::Evoke)
            .count(),
        2
    );
    let facts = engine::ai_support::evoke_prompt_facts(runner.state()).expect("an evoke prompt");
    let engine::ai_support::EvokePromptDescriptor::CastingVariant { evoke_action, .. } =
        facts.descriptor
    else {
        panic!("not a casting menu");
    };
    assert_eq!(
        *evoke_action,
        GameAction::ChooseCastingVariant { index: granted }
    );
}
