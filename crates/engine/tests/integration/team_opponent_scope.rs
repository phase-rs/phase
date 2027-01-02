//! CR 102.3: in a multiplayer game between teams, a player's teammates are not
//! their opponents. Each card here says "opponent" (Shaman's Trance says "other
//! players", which includes teammates) and is played from its printed Oracle
//! text in a team format.

use engine::ai_support;
use engine::game::casting::{can_cast_object_now, display_spell_cost};
use engine::game::deck_loading::DeckEntry;
use engine::game::derived_views::{derive_views, PlayerConditionKind};
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::types::ability::{ChosenAttribute, ContinuousModification, ControllerRef, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    with_recovered_payment_board, CastPaymentMode, GameState, PersistedGameState, PileSide,
    PlayerDeckPool, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Map, Value};
use std::sync::Arc;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const AETHERSNATCH: &str = "Gain control of target spell. You may choose new targets for it. (If that spell becomes a permanent, it enters under your control.)";
const BEAST_WITHIN: &str =
    "Destroy target permanent. Its controller creates a 3/3 green Beast creature token.";
const CLIFFSIDE_RESCUER: &str = "Vigilance\n{T}, Sacrifice this creature: Target permanent you control gains protection from each of your opponents until end of turn. (It can't be blocked, targeted, dealt damage, enchanted, or equipped by anything controlled by those players.)";
const DONATE: &str = "Target player gains control of target permanent you control.";
const MURDER: &str = "Destroy target creature.";
const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";
const FACT_OR_FICTION: &str = "Reveal the top five cards of your library. An opponent separates those cards into two piles. Put one pile into your hand and the other into your graveyard.";
const LASH_OUT: &str = "Lash Out deals 3 damage to target creature. Clash with an opponent. If you win, Lash Out deals 3 damage to that creature's controller. (Each clashing player reveals the top card of their library, then puts that card on their choice of the top or bottom. A player wins if their card had a greater mana value.)";
const MAKE_AN_EXAMPLE: &str = "Each opponent separates the creatures they control into two piles. For each opponent, you choose one of their piles. Each opponent sacrifices the creatures in their chosen pile. (Piles can be empty.)";
const SEIZE_THE_SPOTLIGHT: &str = "Each opponent chooses fame or fortune. For each player who chose fame, gain control of a creature that player controls until end of turn. Untap those creatures and they gain haste until end of turn. For each player who chose fortune, you draw a card and create a Treasure token.";
const CAPITAL_PUNISHMENT: &str = "Council's dilemma — Starting with you, each player votes for death or taxes. Each opponent sacrifices a creature of their choice for each death vote and discards a card for each taxes vote.";
const SHAMANS_TRANCE: &str = "Other players can't play lands or cast spells from their graveyards this turn. You may play lands and cast spells from other players' graveyards this turn as though those cards were in your graveyard.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const SINEW_DANCER: &str = "{3}{W}, {T}: Tap target creature.\nCorrupted — {W}, {T}: Tap target creature. Activate only if an opponent has three or more poison counters.";
const LUXURY_SUITE: &str =
    "This land enters tapped unless you have two or more opponents.\n{T}: Add {B} or {R}.";

/// P0 and P1 against P2 and P3, in P0's team's main phase.
fn two_headed_giant() -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// P0, P1 and P2 are teammates against P3.
fn archenemy_is_p3() -> FormatConfig {
    FormatConfig {
        archenemy_player: Some(P3),
        ..FormatConfig::archenemy()
    }
}

/// The formats in which P1 is P0's teammate and P3 is their opponent.
fn team_formats() -> [FormatConfig; 2] {
    [FormatConfig::two_headed_giant(), archenemy_is_p3()]
}

/// A free instant in `player`'s hand.
fn instant(scenario: &mut GameScenario, player: PlayerId, name: &str, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, oracle)
        .id()
}

fn mana(scenario: &mut GameScenario, player: PlayerId, color: ManaType, amount: usize) {
    let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(player, vec![unit; amount]);
}

fn power(runner: &mut GameRunner, creature: ObjectId) -> Option<i32> {
    evaluate_layers(runner.state_mut());
    runner.state().objects[&creature].power(Reader::Outside)
}

/// Casts Beast Within on a land of each of P1 and P2, and returns how many
/// Beasts P0, P1 and P2 then control.
fn beasts_after_beast_within(
    runner: &mut GameRunner,
    spells: [ObjectId; 2],
    lands: [ObjectId; 2],
) -> [usize; 3] {
    for (spell, land) in spells.into_iter().zip(lands) {
        runner.cast(spell).target_object(land).resolve();
        assert_eq!(runner.state().objects[&land].zone, Zone::Graveyard);
    }
    let state = runner.state();
    [P0, P1, P2].map(|player| {
        state
            .battlefield
            .iter()
            .map(|id| &state.objects[id])
            .filter(|object| object.name == "Beast" && object.controller == player)
            .count()
    })
}

/// Whether P0 may activate Sinew Dancer's corrupted ability.
fn corrupted_ability_is_legal(runner: &GameRunner, dancer: ObjectId) -> bool {
    ai_support::legal_actions(runner.state())
        .iter()
        .any(|action| {
            matches!(action, GameAction::ActivateAbility { source_id, ability_index: 1, .. } if *source_id == dancer)
        })
}

#[test]
fn silence_stops_only_the_other_team() {
    let mut scenario = two_headed_giant();
    let silence = instant(
        &mut scenario,
        P0,
        "Silence",
        "Your opponents can't cast spells this turn.",
    );
    let spells = [P1, P2].map(|player| (player, instant(&mut scenario, player, "Opt", OPT)));
    let mut runner = scenario.build();
    let castable = |runner: &GameRunner| {
        spells.map(|(player, spell)| can_cast_object_now(runner.state(), player, spell))
    };
    assert_eq!(castable(&runner), [true, true]);

    runner.cast(silence).resolve();

    assert_eq!(
        (castable(&runner), players_who_cant_cast(&runner)),
        ([true, false], vec![P2, P3])
    );
}

#[test]
fn shamans_trance_stops_a_teammate_too() {
    let mut scenario = two_headed_giant();
    let trance = instant(&mut scenario, P0, "Shaman's Trance", SHAMANS_TRANCE);
    let flashback = [P0, P1, P2].map(|player| {
        mana(&mut scenario, player, ManaType::Blue, 3);
        let spell = scenario
            .add_spell_to_graveyard(player, "Think Twice", true)
            .from_oracle_text_with_keywords(&["Flashback"], "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)")
            .id();
        (player, spell)
    });
    let mut runner = scenario.build();
    let castable = |runner: &GameRunner| {
        flashback.map(|(player, spell)| can_cast_object_now(runner.state(), player, spell))
    };
    assert_eq!(castable(&runner), [true, true, true]);

    runner.cast(trance).resolve();

    assert_eq!(castable(&runner), [true, false, false]);
}

#[test]
fn malignus_ignores_its_controllers_team() {
    let mut scenario = two_headed_giant();
    scenario.with_life(P0, 25).with_life(P1, 25);
    scenario.with_life(P2, 5).with_life(P3, 5);
    let malignus = scenario
        .add_creature_from_oracle(P0, "Malignus", 0, 0, "Malignus's power and toughness are each equal to half the highest life total among your opponents, rounded up.\nDamage that would be dealt by this creature can't be prevented.")
        .id();
    let mut runner = scenario.build();
    assert_eq!(power(&mut runner, malignus), Some(5));
}

#[test]
fn adamaro_ignores_a_teammates_hand() {
    let mut scenario = two_headed_giant();
    scenario
        .with_cards_in_hand(P1, &["Forest"; 6])
        .with_cards_in_hand(P2, &["Forest"; 3])
        .with_cards_in_hand(P3, &["Forest"; 1]);
    let adamaro = scenario
        .add_creature_from_oracle(P0, "Adamaro, First to Desire", 0, 0, "Adamaro's power and toughness are each equal to the number of cards in the hand of the opponent with the most cards in hand.")
        .id();
    let mut runner = scenario.build();
    assert_eq!(power(&mut runner, adamaro), Some(3));
}

#[test]
fn gnoll_war_band_counts_only_damaged_opponents() {
    let mut scenario = two_headed_giant();
    let shocks = [(); 2].map(|()| instant(&mut scenario, P0, "Shock", SHOCK));
    let gnolls = scenario
        .add_creature_to_hand(P0, "Gnoll War Band", 5, 5)
        .from_oracle_text_with_keywords(&["Menace", "Myriad"], "This spell costs {1} less to cast for each opponent who was dealt damage this turn.\nMenace\nMyriad (Whenever this creature attacks, for each opponent other than defending player, you may create a token copy that's tapped and attacking that player or a planeswalker they control. Exile the tokens at end of combat.)")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 5,
        })
        .id();
    let mut runner = scenario.build();
    for (shock, target, generic) in [(shocks[0], P1, 5), (shocks[1], P2, 4)] {
        runner.cast(shock).target_player(target).resolve();
        assert_eq!(
            display_spell_cost(runner.state(), P0, gnolls),
            Some(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic,
            }),
            "after damage to {target:?}"
        );
    }
}

#[test]
fn atarkas_command_leaves_its_controllers_team_able_to_gain_life() {
    let mut scenario = two_headed_giant();
    let command = instant(&mut scenario, P0, "Atarka's Command", "Choose two —\n• Your opponents can't gain life this turn.\n• Atarka's Command deals 3 damage to each opponent.\n• You may put a land card from your hand onto the battlefield.\n• Creatures you control get +1/+1 and gain reach until end of turn.");
    let reunions = [(); 3].map(|()| {
        instant(
            &mut scenario,
            P0,
            "Heroes' Reunion",
            "Target player gains 7 life.",
        )
    });
    let mut runner = scenario.build();
    let gain = |runner: &mut GameRunner, spell: ObjectId, player: PlayerId| {
        let before = team_life_total(runner.state(), player);
        runner.cast(spell).target_player(player).resolve();
        team_life_total(runner.state(), player) - before
    };
    assert_eq!(gain(&mut runner, reunions[0], P2), 7);

    runner.cast(command).modes(&[0, 3]).resolve();

    assert_eq!(gain(&mut runner, reunions[1], P0), 7);
    assert_eq!(gain(&mut runner, reunions[2], P2), 0);
}

#[test]
fn fact_or_fiction_offers_only_the_other_team() {
    let mut scenario = two_headed_giant();
    scenario.with_library_top(P0, &["Forest"; 5]);
    let spell = instant(&mut scenario, P0, "Fact or Fiction", FACT_OR_FICTION);
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::SeparatePilesChooseOpponent { candidates, .. } => {
            assert_eq!(candidates, &vec![P2, P3])
        }
        other => panic!("expected the opponent choice, got {other:?}"),
    }
}

#[test]
fn boneyard_parley_offers_only_the_other_team() {
    let mut scenario = two_headed_giant();
    let creatures = [P0, P2].map(|player| {
        scenario
            .add_creature_to_graveyard(player, "Grizzly Bears", 2, 2)
            .id()
    });
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Boneyard Parley", false, "Exile up to five target creature cards from graveyards. An opponent separates those cards into two piles. Put all cards from the pile of your choice onto the battlefield under your control and the rest into their owners' graveyards.")
        .id();
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_objects(&creatures).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::SeparatePilesChooseOpponent { candidates, .. } => {
            assert_eq!(candidates, &vec![P2, P3])
        }
        other => panic!("expected the opponent choice, got {other:?}"),
    }
}

#[test]
fn lash_out_clashes_only_with_the_other_team() {
    let mut scenario = two_headed_giant();
    for player in [P0, P1, P2, P3] {
        scenario.add_card_to_library_top(player, "Forest");
    }
    let target = scenario.add_vanilla(P2, 5, 5);
    let spell = instant(&mut scenario, P0, "Lash Out", LASH_OUT);
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_object(target).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::ClashChooseOpponent { candidates, .. } => {
            assert_eq!(candidates, &vec![P2, P3])
        }
        other => panic!("expected the clash choice, got {other:?}"),
    }
}

#[test]
fn master_of_ceremonies_asks_only_the_other_team() {
    let mut scenario = two_headed_giant();
    scenario.at_phase(Phase::Untap);
    scenario.add_creature_from_oracle(P0, "Master of Ceremonies", 3, 4, "At the beginning of your upkeep, each opponent chooses money, friends, or secrets. For each player who chose money, you and that player each create a Treasure token. For each player who chose friends, you and that player each create a 1/1 green and white Citizen creature token. For each player who chose secrets, you and that player each draw a card.");
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    runner.advance_until_stack_empty();
    let mut asked = Vec::new();
    while let WaitingFor::VoteChoice { player, .. } = runner.state().waiting_for {
        asked.push(player);
        runner
            .act(GameAction::ChooseOption {
                choice: "money".to_string(),
            })
            .expect("the choice is accepted");
    }
    assert_eq!(asked, vec![P2, P3]);
}

#[test]
fn desecration_demon_offers_only_the_other_team() {
    let mut scenario = two_headed_giant();
    scenario.add_creature_from_oracle(P0, "Desecration Demon", 6, 6, "Flying\nAt the beginning of each combat, any opponent may sacrifice a creature of their choice. If a player does, tap this creature and put a +1/+1 counter on it.");
    for player in [P1, P2, P3] {
        scenario.add_vanilla(player, 2, 2);
    }
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);
    runner.advance_until_stack_empty();
    let mut asked = Vec::new();
    while let WaitingFor::OpponentMayChoice { player, .. } = runner.state().waiting_for {
        asked.push(player);
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("the offer may be declined");
    }
    assert_eq!(asked, vec![P2, P3]);
}

#[test]
fn luxury_suite_enters_tapped_for_a_hero_but_not_for_the_archenemy() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let suites = [P0, P1].map(|player| {
        let suite = scenario
            .add_land_to_hand(player, "Luxury Suite")
            .from_oracle_text(LUXURY_SUITE)
            .id();
        (player, suite)
    });
    let mut runner = scenario.build();
    let enters_tapped = suites.map(|(player, suite)| {
        let state = runner.state_mut();
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        let card_id = state.objects[&suite].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: suite,
                card_id,
            })
            .expect("the land is played");
        runner.state().objects[&suite].tapped
    });
    assert_eq!(enters_tapped, [false, true]);
}

#[test]
fn fiendish_duo_doubles_only_damage_to_the_other_team() {
    let mut scenario = two_headed_giant();
    scenario
        .add_creature(P0, "Fiendish Duo", 5, 5)
        .from_oracle_text_with_keywords(&["First strike"], "First strike (This creature deals combat damage before creatures without first strike.)\nIf a source would deal damage to an opponent, it deals double that damage to that player instead.");
    let shocks = [P1, P2].map(|target| (instant(&mut scenario, P0, "Shock", SHOCK), target));
    let mut runner = scenario.build();
    let lost = shocks.map(|(shock, target)| {
        let before = team_life_total(runner.state(), target);
        runner.cast(shock).target_player(target).resolve();
        before - team_life_total(runner.state(), target)
    });
    assert_eq!(lost, [2, 4]);
}

#[test]
fn bruvac_doubles_only_the_other_teams_mill() {
    let mut scenario = two_headed_giant();
    scenario.add_creature_from_oracle(P0, "Bruvac the Grandiloquent", 1, 4, "If an opponent would mill one or more cards, they mill twice that many cards instead. (To mill a card, a player puts the top card of their library into their graveyard.)");
    let scours = [P1, P2].map(|target| {
        scenario.with_library_top(target, &["Forest"; 12]);
        let scour = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Tome Scour",
                false,
                "Target player mills five cards.",
            )
            .id();
        (scour, target)
    });
    let mut runner = scenario.build();
    let milled = scours.map(|(scour, target)| {
        let outcome = runner.cast(scour).target_player(target).resolve();
        outcome.zone_count(target, Zone::Graveyard)
    });
    assert_eq!(milled, [5, 10]);
}

#[test]
fn crafty_cutpurse_takes_only_the_other_teams_tokens() {
    let mut scenario = two_headed_giant();
    let cutpurse = scenario
        .add_creature_to_hand(P0, "Crafty Cutpurse", 2, 2)
        .from_oracle_text_with_keywords(&["Flash"], "Flash\nWhen this creature enters, each token that would be created under an opponent's control this turn is created under your control instead.")
        .id();
    let spells = [(); 2].map(|()| instant(&mut scenario, P0, "Beast Within", BEAST_WITHIN));
    let lands = [P1, P2].map(|player| scenario.add_land(player, "Forest").id());
    let mut runner = scenario.build();
    runner.cast(cutpurse).resolve();
    assert_eq!(
        beasts_after_beast_within(&mut runner, spells, lands),
        [1, 1, 0]
    );
}

#[test]
fn halving_season_halves_only_the_other_teams_tokens() {
    let mut scenario = two_headed_giant();
    scenario.add_enchantment_from_oracle(P0, "Halving Season", "If an opponent would create one or more tokens, they create half that many of each of those kinds of tokens instead, rounded down.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.");
    let spells = [(); 2].map(|()| instant(&mut scenario, P0, "Beast Within", BEAST_WITHIN));
    let lands = [P1, P2].map(|player| scenario.add_land(player, "Forest").id());
    let mut runner = scenario.build();
    assert_eq!(
        beasts_after_beast_within(&mut runner, spells, lands),
        [0, 1, 0]
    );
}

#[test]
fn sinew_dancer_reads_the_other_teams_poison() {
    let mut scenario = two_headed_giant();
    mana(&mut scenario, P0, ManaType::White, 1);
    let dancer = scenario
        .add_creature_from_oracle(P0, "Sinew Dancer", 1, 1, SINEW_DANCER)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().players[1].poison_counters = 3;
    assert!(!corrupted_ability_is_legal(&runner, dancer));

    // CR 810.10a: a player's poison is read as the team's total.
    runner.state_mut().players[2].poison_counters = 2;
    runner.state_mut().players[3].poison_counters = 1;
    assert!(corrupted_ability_is_legal(&runner, dancer));
}

#[test]
fn sinew_dancer_ignores_a_poisoned_opponent_who_left_the_game() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    mana(&mut scenario, P0, ManaType::White, 1);
    let dancer = scenario
        .add_creature_from_oracle(P0, "Sinew Dancer", 1, 1, SINEW_DANCER)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().players[1].poison_counters = 3;
    assert!(corrupted_ability_is_legal(&runner, dancer));

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");

    // CR 800.4a: a player who left the game is no longer an opponent.
    assert!(!corrupted_ability_is_legal(&runner, dancer));
}

#[test]
fn aura_of_silence_taxes_only_the_other_team() {
    let mut scenario = two_headed_giant();
    scenario.add_enchantment_from_oracle(P0, "Aura of Silence", "Artifact and enchantment spells your opponents cast cost {2} more to cast.\nSacrifice this enchantment: Destroy target artifact or enchantment.");
    let rings = [P1, P2].map(|player| {
        let ring = scenario
            .add_artifact_to_hand_from_oracle(player, "Sol Ring", "{T}: Add {C}{C}.")
            .with_mana_cost(ManaCost::generic(1))
            .id();
        (player, ring)
    });
    let runner = scenario.build();
    assert_eq!(
        rings.map(|(player, ring)| display_spell_cost(runner.state(), player, ring)),
        [Some(ManaCost::generic(1)), Some(ManaCost::generic(3))]
    );
}

#[test]
fn telepathy_reveals_only_the_other_teams_hands() {
    let mut scenario = two_headed_giant();
    scenario.add_enchantment_from_oracle(
        P0,
        "Telepathy",
        "Your opponents play with their hands revealed.",
    );
    let teammate_card = scenario.add_card_to_hand(P1, "Shivan Dragon");
    let opponent_card = scenario.add_card_to_hand(P2, "Serra Angel");
    let mut runner = scenario.build();
    // Continuous reveals are published at the end of an action.
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority is legal");
    let seen = |viewer, card| {
        filter_state_for_viewer(runner.state(), viewer).objects[&card]
            .name
            .clone()
    };
    assert_eq!(seen(P2, teammate_card), HIDDEN_CARD_NAME);
    assert_eq!(seen(P0, opponent_card), "Serra Angel");
}

#[test]
fn abyssal_persecutor_does_not_save_its_controllers_team() {
    let mut scenario = two_headed_giant();
    for player in [P0, P1, P2, P3] {
        scenario.with_life(player, 1);
    }
    scenario
        .add_creature(P0, "Abyssal Persecutor", 6, 6)
        .from_oracle_text_with_keywords(
            &["Flying", "Trample"],
            "Flying, trample\nYou can't win the game and your opponents can't lose the game.",
        );
    let shocks = [(); 2].map(|()| instant(&mut scenario, P0, "Shock", SHOCK));
    let mut runner = scenario.build();
    let lost = |runner: &GameRunner| {
        [P0, P1, P2, P3].map(|p| runner.state().players[p.0 as usize].is_eliminated)
    };

    runner.cast(shocks[0]).target_player(P2).resolve();
    assert_eq!(team_life_total(runner.state(), P2), 0);
    assert_eq!(lost(&runner), [false; 4]);

    // CR 810.8a: the team at 0 life loses together.
    runner.cast(shocks[1]).target_player(P0).resolve();
    assert_eq!(team_life_total(runner.state(), P0), 0);
    assert_eq!(lost(&runner), [true, true, false, false]);
}

#[test]
fn joyful_stormsculptor_spares_a_battle_a_teammate_protects() {
    let mut scenario = two_headed_giant();
    scenario.add_creature_from_oracle(P0, "Joyful Stormsculptor", 2, 3, "When this creature enters, create two 1/1 blue and red Elemental creature tokens.\nWhenever you cast a spell that has convoke, this creature deals 1 damage to each opponent and each battle they protect.");
    let spirits = scenario
        .add_spell_to_hand(P0, "Triplicate Spirits", false)
        .from_oracle_text_with_keywords(&["Convoke"], "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nCreate three 1/1 white Spirit creature tokens with flying.")
        .id();
    let sieges = [(P2, P1), (P0, P2)].map(|(controller, protector)| {
        let siege = scenario
            .add_creature(controller, "Invasion of Ergamon", 0, 0)
            .id();
        (siege, protector)
    });
    let mut runner = scenario.build();
    for (siege, protector) in sieges {
        let object = runner.state_mut().objects.get_mut(&siege).unwrap();
        object.card_types.core_types = vec![CoreType::Battle];
        object.card_types.subtypes = vec!["Siege".to_string()];
        object.base_card_types = object.card_types.clone();
        object.set_power(None);
        object.set_toughness(None);
        object.set_copiable_base_power(None);
        object.set_copiable_base_toughness(None);
        object.set_defense(Some(5));
        object.base_defense = Some(5);
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Defense, 5);
        object
            .chosen_attributes
            .push(ChosenAttribute::Player(protector));
    }

    let outcome = runner.cast(spirits).resolve();

    assert_eq!(
        sieges.map(|(siege, _)| outcome.counters(siege, CounterType::Defense)),
        [5, 4]
    );
}

#[test]
fn cliffside_rescuer_protects_only_from_the_other_team() {
    let mut scenario = two_headed_giant();
    let rescuer = scenario
        .add_creature(P0, "Cliffside Rescuer", 2, 2)
        .from_oracle_text_with_keywords(&["Vigilance"], CLIFFSIDE_RESCUER)
        .id();
    let protected = scenario.add_vanilla(P0, 2, 2);
    let murders = [P1, P2].map(|player| {
        let murder = instant(&mut scenario, player, "Murder", MURDER);
        (player, murder)
    });
    let mut runner = scenario.build();
    let castable = |runner: &GameRunner| {
        murders.map(|(player, murder)| can_cast_object_now(runner.state(), player, murder))
    };
    assert_eq!(castable(&runner), [true, true]);

    // The protected creature is then the only creature on the battlefield.
    runner
        .activate(rescuer, 0)
        .target_object(protected)
        .resolve();

    assert_eq!(runner.state().objects[&rescuer].zone, Zone::Graveyard);
    assert_eq!(castable(&runner), [true, false]);
}

/// CR 702.16i + CR 608.2h: Cliffside Rescuer's protection stays with the players who were its
/// controller's opponents as it resolved, whoever controls the permanent later.
#[test]
fn cliffside_rescuers_protection_outlasts_a_change_of_control() {
    let mut scenario = two_headed_giant();
    let rescuer = scenario
        .add_creature(P0, "Cliffside Rescuer", 2, 2)
        .from_oracle_text_with_keywords(&["Vigilance"], CLIFFSIDE_RESCUER)
        .id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    // Beast Within always has a choice of targets.
    let _others = [(); 2].map(|()| scenario.add_basic_land(P1, ManaColor::Green));
    let donate = scenario
        .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
        .id();
    let players = [P0, P1, P2, P3];
    let spells = players.map(|player| instant(&mut scenario, player, "Beast Within", BEAST_WITHIN));
    let mut runner = scenario.build();
    // Whether each player may aim Beast Within at the Forest.
    let may_target = |runner: &GameRunner| {
        [0, 1, 2, 3].map(|seat| {
            let mut state = runner.state().clone();
            state.priority_player = players[seat];
            state.waiting_for = WaitingFor::Priority {
                player: players[seat],
            };
            let card_id = state.objects[&spells[seat]].card_id;
            let mut branch = GameRunner::from_state(state);
            branch
                .act(GameAction::CastSpell {
                    object_id: spells[seat],
                    card_id,
                    targets: Vec::new(),
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("Beast Within has other legal targets");
            let WaitingFor::TargetSelection { selection, .. } = &branch.state().waiting_for else {
                panic!("expected Beast Within's target choice");
            };
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(forest))
        })
    };
    assert_eq!(may_target(&runner), [true; 4]);

    runner.activate(rescuer, 0).target_object(forest).resolve();
    assert_eq!(may_target(&runner), [true, true, false, false]);

    runner
        .cast(donate)
        .target_player(P2)
        .target_object(forest)
        .resolve();
    assert_eq!(runner.state().objects[&forest].controller, P2);
    assert_eq!(may_target(&runner), [true, true, false, false]);
}

/// Passes priority until the top of the stack has resolved. Keeps the targets of a spell taken with
/// Aethersnatch.
fn resolve_top_through_priority(runner: &mut GameRunner) {
    let before = runner.state().stack.len();
    while runner.state().stack.len() == before
        || matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        )
    {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            ref other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("the stack resolves");
    }
}

/// Passes priority until `player` has it.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    while !matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
    {
        runner.act(GameAction::PassPriority).expect("pass");
    }
}

fn players_who_cant_cast(runner: &GameRunner) -> Vec<PlayerId> {
    derive_views(runner.state(), None)
        .player_status
        .into_iter()
        .filter(|row| row.kind == PlayerConditionKind::CantCastSpells)
        .map(|row| row.player)
        .collect()
}

/// Whether the player with priority is offered `spell` as a legal action.
fn is_offered(runner: &GameRunner, spell: ObjectId) -> bool {
    ai_support::legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// CR 109.5 + CR 611.2a: P2 takes P0's Silence, so "your opponents" are P0 and P1, for the rest of
/// the turn, although the card is in P0's graveyard by then.
#[test]
fn a_taken_silence_stops_its_owners_team() {
    let mut scenario = two_headed_giant();
    let silence = instant(
        &mut scenario,
        P0,
        "Silence",
        "Your opponents can't cast spells this turn.",
    );
    let snatch = instant(&mut scenario, P2, "Aethersnatch", AETHERSNATCH);
    let players = [P0, P1, P2, P3];
    let opts = players.map(|player| instant(&mut scenario, player, "Opt", OPT));
    for player in players {
        scenario.with_library_top(player, &["Forest"; 5]);
    }
    let mut runner = scenario.build();

    runner.cast(silence).commit();
    pass_priority_to(&mut runner, P2);
    runner.cast(snatch).target_object(silence).commit();
    resolve_top_through_priority(&mut runner);
    assert_eq!(runner.state().objects[&silence].controller, P2);
    resolve_top_through_priority(&mut runner);
    assert_eq!(runner.state().objects[&silence].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&silence].controller, P0);

    let offered = |runner: &mut GameRunner| {
        [0, 1, 2, 3].map(|seat| {
            pass_priority_to(runner, players[seat]);
            is_offered(runner, opts[seat])
        })
    };
    assert_eq!(offered(&mut runner), [false, false, true, true]);
    assert_eq!(players_who_cant_cast(&runner), vec![P0, P1]);

    runner.advance_to_phase(Phase::End);
    assert_eq!(offered(&mut runner), [false, false, true, true]);
    assert_eq!(players_who_cant_cast(&runner), vec![P0, P1]);

    runner.advance_to_phase(Phase::Upkeep);
    let castable =
        [0, 1, 2, 3].map(|seat| can_cast_object_now(runner.state(), players[seat], opts[seat]));
    assert_eq!(castable, [true; 4]);
    assert_eq!(players_who_cant_cast(&runner), vec![]);
}

fn saved(state: &GameState) -> Value {
    serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the game is saved")
}

fn restored(saved: Value) -> Result<GameRunner, String> {
    serde_json::from_value::<PersistedGameState>(saved)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map(GameRunner::from_state)
        .map_err(|error| error.to_string())
}

/// Applies `edit` to every JSON object in `value`.
fn edit_objects(value: &mut Value, edit: &mut impl FnMut(&mut Map<String, Value>)) {
    match value {
        Value::Object(object) => {
            edit(object);
            object
                .values_mut()
                .for_each(|child| edit_objects(child, edit));
        }
        Value::Array(values) => values
            .iter_mut()
            .for_each(|child| edit_objects(child, edit)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// Every restriction on players in `saved` as v0.153.0 wrote one on opponents or other players.
fn with_unnamed_opponents(mut saved: Value) -> Value {
    edit_objects(&mut saved, &mut |object| {
        if object.get("type") == Some(&json!("ProhibitActivity")) {
            object.insert(
                "affected_players".to_string(),
                json!({ "type": "OpponentsOfSourceController" }),
            );
        }
    });
    saved
}

fn assert_refused(saved: Value) {
    let Err(error) = restored(saved) else {
        panic!("the saved game must be refused");
    };
    assert!(
        error.contains("RESTORE_INCOMPATIBLE_TEAMMATE_AS_OPPONENT"),
        "{error}"
    );
}

/// CR 702.16i + CR 608.2h: v0.153.0 saved the Avatar's protection as one grant that follows
/// whoever controls the Figure. Restored, it still is from P0's opponents after a Donate.
#[test]
fn a_restored_figure_of_fable_keeps_its_protection_after_donate() {
    const FIGURE_OF_FABLE: &str = "{G/W}: This creature becomes a Kithkin Scout with base power and toughness 2/3.\n{1}{G/W}{G/W}: If this creature is a Scout, it becomes a Kithkin Soldier with base power and toughness 4/5.\n{3}{G/W}{G/W}{G/W}: If this creature is a Soldier, it becomes a Kithkin Avatar with base power and toughness 7/8 and protection from each of your opponents.";
    let mut scenario = two_headed_giant();
    mana(&mut scenario, P0, ManaType::Green, 12);
    let figure = scenario
        .add_creature_from_oracle(P0, "Figure of Fable", 1, 1, FIGURE_OF_FABLE)
        .with_subtypes(vec!["Kithkin"])
        .id();
    // Murder always has another legal target.
    let _bears = [(); 2].map(|()| scenario.add_vanilla(P1, 2, 2));
    let donate = scenario
        .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
        .id();
    let players = [P0, P1, P2, P3];
    let murders = players.map(|player| instant(&mut scenario, player, "Murder", MURDER));
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Kithkin", "Scout", "Soldier", "Avatar"]
        .map(String::from)
        .into();
    for index in 0..3 {
        runner.activate(figure, index).resolve();
    }

    let mut old = runner.state().clone();
    let protection = |modification: &ContinuousModification| {
        matches!(
            modification,
            ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::FromPlayer(_)),
            }
        )
    };
    let mut rewritten = 0;
    for effect in old.transient_continuous_effects.iter_mut() {
        if effect.modifications.iter().any(protection) {
            effect
                .modifications
                .retain(|modification| !protection(modification));
            effect
                .modifications
                .push(ContinuousModification::AddKeyword {
                    keyword: Keyword::Protection(ProtectionTarget::FromPlayer(
                        ControllerRef::Opponent,
                    )),
                });
            rewritten += 1;
        }
    }
    assert_eq!(rewritten, 1);
    evaluate_layers(&mut old);
    // The state a payment can go back to holds the grant too.
    let paying = restored(saved(&with_recovered_payment_board(old.clone()))).expect("it loads");
    let payment = paying.state().payment_transaction.as_deref();
    let checkpoint = payment.and_then(|payment| payment.recovered.as_deref());
    assert_eq!(
        checkpoint
            .expect("the recovery state")
            .state
            .transient_continuous_effects,
        paying.state().transient_continuous_effects
    );
    let mut runner = restored(saved(&old)).expect("the game loads");

    let may_target = |runner: &GameRunner| {
        [0, 1, 2, 3].map(|seat| {
            let mut state = runner.state().clone();
            state.priority_player = players[seat];
            state.waiting_for = WaitingFor::Priority {
                player: players[seat],
            };
            let card_id = state.objects[&murders[seat]].card_id;
            let mut branch = GameRunner::from_state(state);
            branch
                .act(GameAction::CastSpell {
                    object_id: murders[seat],
                    card_id,
                    targets: Vec::new(),
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("Murder has other legal targets");
            let WaitingFor::TargetSelection { selection, .. } = &branch.state().waiting_for else {
                panic!("expected Murder's target choice");
            };
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(figure))
        })
    };
    assert_eq!(may_target(&runner), [true, true, false, false]);

    runner
        .cast(donate)
        .target_player(P2)
        .target_object(figure)
        .resolve();
    let donated = &runner.state().objects[&figure];
    assert_eq!(donated.controller, P2);
    assert_eq!(
        (
            donated.power(Reader::Outside),
            donated.toughness(Reader::Outside)
        ),
        (Some(7), Some(8))
    );
    assert_eq!(donated.card_types.subtypes, ["Kithkin", "Avatar"]);
    assert_eq!(may_target(&runner), [true, true, false, false]);
}

/// CR 102.3: v0.153.0 wrote both Silence's "your opponents" and the "other players" of Shaman's
/// Trance as one scope that is read when a player acts, so a save can't say whom it stops. Between
/// two players, both words name the same player.
#[test]
fn restored_restrictions_on_unnamed_opponents_are_refused_in_a_team_game() {
    const SILENCE: &str = "Your opponents can't cast spells this turn.";
    for (name, oracle, resolved, format) in [
        (
            "Shaman's Trance",
            SHAMANS_TRANCE,
            true,
            Some(archenemy_is_p3()),
        ),
        (
            "Shaman's Trance",
            SHAMANS_TRANCE,
            false,
            Some(archenemy_is_p3()),
        ),
        ("Silence", SILENCE, true, Some(archenemy_is_p3())),
        (
            "Shaman's Trance",
            SHAMANS_TRANCE,
            true,
            Some(FormatConfig::two_headed_giant()),
        ),
        (
            "Shaman's Trance",
            SHAMANS_TRANCE,
            false,
            Some(FormatConfig::two_headed_giant()),
        ),
        (
            "Silence",
            SILENCE,
            true,
            Some(FormatConfig::two_headed_giant()),
        ),
        (
            "Silence",
            SILENCE,
            false,
            Some(FormatConfig::two_headed_giant()),
        ),
        ("Shaman's Trance", SHAMANS_TRANCE, true, None),
        ("Shaman's Trance", SHAMANS_TRANCE, false, None),
        ("Silence", SILENCE, true, None),
    ] {
        let teams = format.is_some();
        let mut scenario = match format {
            Some(format) => GameScenario::new_with_format(format, 4, 42),
            None => GameScenario::new(),
        };
        scenario.at_phase(Phase::PreCombatMain);
        let spell = instant(&mut scenario, P0, name, oracle);
        mana(&mut scenario, P1, ManaType::Blue, 3);
        let think_twice = scenario
            .add_spell_to_graveyard(P1, "Think Twice", true)
            .from_oracle_text_with_keywords(&["Flashback"], "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)")
            .id();
        let mut runner = scenario.build();
        // The archenemy has the first turn.
        pass_priority_to(&mut runner, P0);
        runner.cast(spell).commit();
        if resolved {
            resolve_top_through_priority(&mut runner);
        }

        let old = with_unnamed_opponents(saved(runner.state()));
        // An unresolved Silence names the opponents when it resolves.
        if teams && (resolved || name == "Shaman's Trance") {
            assert_refused(old);
            continue;
        }
        let mut runner = restored(old).expect("the game loads");
        if !resolved {
            resolve_top_through_priority(&mut runner);
        }
        // P1 is P0's teammate in the team game, whom Silence doesn't stop.
        assert_eq!(
            can_cast_object_now(runner.state(), P1, think_twice),
            teams,
            "{name}, resolved {resolved}"
        );
    }
}

/// A card that is only in a library or a deck list restricts nobody.
#[test]
fn a_restored_team_game_may_have_an_unplayed_shamans_trance() {
    let mut scenario = two_headed_giant();
    let trance = instant(&mut scenario, P0, "Shaman's Trance", SHAMANS_TRANCE);
    let mut runner = scenario.build();
    let abilities = runner.state().objects[&trance].abilities.to_vec();
    let deck = DeckEntry {
        card: CardFace {
            name: "Shaman's Trance".to_string(),
            abilities,
            ..Default::default()
        },
        count: 1,
    };
    runner.state_mut().deck_pools.push(PlayerDeckPool {
        player: P0,
        registered_main: Arc::new(vec![deck]),
        ..Default::default()
    });
    let old = with_unnamed_opponents(saved(runner.state()));
    assert!(
        old.to_string()
            .matches("OpponentsOfSourceController")
            .count()
            >= 2
    );
    restored(old).expect("the game loads");
}

/// A team game as v0.153.0 saved it during a choice: every other player counted as an opponent, as
/// they are in the free-for-all game `state`.
fn released_team_game(state: &GameState, format: &FormatConfig) -> Value {
    let format = serde_json::to_value(format).expect("the format");
    let mut saved = saved(state);
    let mut edited = 0;
    edit_objects(&mut saved, &mut |object| {
        if let Some(saved_format) = object.get_mut("format_config") {
            *saved_format = format.clone();
            edited += 1;
        }
    });
    assert!(edited > 0);
    saved
}

fn free_for_all() -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// CR 102.3 + CR 608.2d: v0.153.0 listed a teammate among the opponents to choose from.
#[test]
fn restored_choices_of_an_opponent_leave_out_the_teammate() {
    for clash in [false, true] {
        let mut scenario = free_for_all();
        for player in [P0, P1, P2, P3] {
            scenario.with_library_top(player, &["Forest"; 5]);
        }
        let target = scenario.add_vanilla(P3, 5, 5);
        let mut runner;
        if clash {
            let spell = instant(&mut scenario, P0, "Lash Out", LASH_OUT);
            runner = scenario.build();
            runner.cast(spell).target_object(target).resolve();
        } else {
            let spell = instant(&mut scenario, P0, "Fact or Fiction", FACT_OR_FICTION);
            runner = scenario.build();
            runner.cast(spell).resolve();
        }
        let choose = |opponent| {
            if clash {
                GameAction::ChooseClashOpponent { opponent }
            } else {
                GameAction::ChoosePileOpponent { opponent }
            }
        };
        let offered = |runner: &GameRunner| match &runner.state().waiting_for {
            WaitingFor::SeparatePilesChooseOpponent { candidates, .. }
            | WaitingFor::ClashChooseOpponent { candidates, .. } => candidates.clone(),
            other => panic!("expected the choice of an opponent, got {other:?}"),
        };
        assert_eq!(offered(&runner), vec![P1, P2, P3]);

        for (format, opponents) in [
            (FormatConfig::two_headed_giant(), vec![P2, P3]),
            (archenemy_is_p3(), vec![P3]),
        ] {
            let mut runner =
                restored(released_team_game(runner.state(), &format)).expect("the game loads");
            assert_eq!(offered(&runner), opponents);
            assert!(runner.act(choose(P1)).is_err());
            runner.act(choose(P3)).expect("P3 is an opponent");
        }

        // A phased-out P3 wasn't listed, which left P0 only teammates.
        let mut old = released_team_game(runner.state(), &archenemy_is_p3());
        edit_objects(&mut old, &mut |object| {
            if let Some(candidates) = object.get_mut("candidates") {
                *candidates = json!([1, 2]);
            }
        });
        assert_refused(old);
    }
}

/// CR 102.3 + CR 608.2d: once v0.153.0 had let a teammate separate the cards, the game is refused.
#[test]
fn a_restored_fact_or_fiction_separated_by_a_teammate_is_refused() {
    let mut scenario = free_for_all();
    scenario.with_library_top(P0, &["Forest"; 5]);
    let spell = instant(&mut scenario, P0, "Fact or Fiction", FACT_OR_FICTION);
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    for (separator, refused) in [(P1, true), (P3, false)] {
        let mut runner = GameRunner::from_state(runner.state().clone());
        let mut act = |action| {
            runner.act(action).expect("the choice is accepted");
            for format in team_formats() {
                let old = released_team_game(runner.state(), &format);
                if refused {
                    assert_refused(old);
                } else {
                    restored(old).expect("the game loads");
                }
            }
        };
        act(GameAction::ChoosePileOpponent {
            opponent: separator,
        });
        act(GameAction::SubmitPilePartition { pile_a: vec![] });
    }
}

/// CR 102.3: "any opponent may" — v0.153.0 queued a teammate for the offer.
#[test]
fn a_restored_desecration_demon_takes_nothing_from_a_teammate() {
    let mut scenario = two_headed_giant();
    let demon = scenario
        .add_creature_from_oracle(P0, "Desecration Demon", 6, 6, "Flying\nAt the beginning of each combat, any opponent may sacrifice a creature of their choice. If a player does, tap this creature and put a +1/+1 counter on it.")
        .id();
    let bears = [P1, P2, P3].map(|player| scenario.add_vanilla(player, 2, 2));
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);
    runner.advance_until_stack_empty();
    let old_prompt = |asked: u8, remaining: Value| {
        let mut old = saved(runner.state());
        let mut edited = 0;
        edit_objects(&mut old, &mut |object| {
            if object.get("type") == Some(&json!("OpponentMayChoice")) {
                let data = object["data"].as_object_mut().expect("the prompt's fields");
                assert_eq!(data["player"], json!(2));
                data.insert("player".to_string(), json!(asked));
                data.insert("remaining".to_string(), remaining.clone());
                edited += 1;
            }
        });
        assert!(edited > 0);
        old
    };

    // P1 is being asked.
    let mut runner_at_teammate = restored(old_prompt(1, json!([2, 3]))).expect("the game loads");
    runner_at_teammate
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the next player is asked");
    assert!(matches!(
        runner_at_teammate.state().waiting_for,
        WaitingFor::OpponentMayChoice { player: P2, .. }
    ));
    assert_eq!(
        runner_at_teammate.state().objects[&bears[0]].zone,
        Zone::Battlefield
    );
    assert!(!runner_at_teammate.state().objects[&demon].tapped);

    // P1 is still to be asked.
    let mut runner_before_teammate =
        restored(old_prompt(2, json!([1, 3]))).expect("the game loads");
    runner_before_teammate
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("the next player is asked");
    assert!(matches!(
        runner_before_teammate.state().waiting_for,
        WaitingFor::OpponentMayChoice { player: P3, .. }
    ));
}

/// Answers every prompt of a resolving "each opponent separates" or "each opponent chooses".
fn answer(runner: &mut GameRunner) {
    let action = match &runner.state().waiting_for {
        WaitingFor::SeparatePilesPartition { eligible, .. } => GameAction::SubmitPilePartition {
            pile_a: eligible.iter().copied().collect(),
        },
        WaitingFor::SeparatePilesChoice { .. } => GameAction::ChoosePile { pile: PileSide::A },
        // Seize the Spotlight: fortune. Capital Punishment: death.
        WaitingFor::VoteChoice { options, .. } => GameAction::ChooseOption {
            choice: options
                .iter()
                .find(|option| *option == "fortune")
                .unwrap_or(&options[0])
                .clone(),
        },
        other => panic!("unexpected prompt {other:?}"),
    };
    runner.act(action).expect("the choice is accepted");
}

/// CR 102.3: "Each opponent separates ..." — v0.153.0 asked a teammate too, who then loses a pile.
/// The game is refused until the teammate's pile is chosen, unless they had nothing to separate.
#[test]
fn a_restored_make_an_example_that_asks_a_teammate_is_refused() {
    for (with_creatures, refused_in_two_headed_giant, refused_in_archenemy) in [
        (
            vec![P1, P2, P3],
            vec![true, true, true, true, false, false],
            vec![true, true, true, true, true, false],
        ),
        (
            vec![P2, P3],
            vec![false; 5],
            vec![true, true, true, true, false],
        ),
    ] {
        let mut scenario = free_for_all();
        for &player in &with_creatures {
            scenario.add_vanilla(player, 2, 2);
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Make an Example", false, MAKE_AN_EXAMPLE)
            .id();
        let mut runner = scenario.build();
        runner.cast(spell).resolve();
        for (format, refused) in [
            (
                FormatConfig::two_headed_giant(),
                refused_in_two_headed_giant,
            ),
            (archenemy_is_p3(), refused_in_archenemy),
        ] {
            let mut runner = GameRunner::from_state(runner.state().clone());
            for (step, refused) in refused.into_iter().enumerate() {
                let old = released_team_game(runner.state(), &format);
                assert_eq!(
                    restored(old.clone()).is_err(),
                    refused,
                    "{with_creatures:?}, step {step}, {:?}",
                    runner.state().waiting_for
                );
                if refused {
                    assert_refused(old);
                }
                answer(&mut runner);
            }
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
        }
    }
}

/// A card whose owner may mill instead of drawing, so a draw stops the game at a prompt.
fn stinkweed_imp(scenario: &mut GameScenario, player: PlayerId) {
    scenario.with_library_top(player, &["Forest"; 20]);
    scenario
        .add_creature_to_graveyard(player, "Stinkweed Imp", 1, 2)
        .from_oracle_text_with_keywords(&["Flying", "Dredge"], "Flying\nWhenever this creature deals combat damage to a creature, destroy that creature.\nDredge 5 (If you would draw a card, you may mill five cards instead. If you do, return this card from your graveyard to your hand.)");
}

/// Whether Seize the Spotlight is being carried out: a player is asked to dredge.
fn may_dredge(runner: &GameRunner) -> bool {
    runner.state().resolving_stack_entry.is_some()
        && matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        )
}

/// CR 102.3: "Each opponent chooses ..." — v0.153.0 asked a teammate too. Seize the Spotlight then
/// pays its controller for the teammate's choice.
#[test]
fn a_restored_seize_the_spotlight_that_asks_a_teammate_is_refused() {
    let mut scenario = free_for_all();
    for player in [P0, P1, P2, P3] {
        stinkweed_imp(&mut scenario, player);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Seize the Spotlight", false, SEIZE_THE_SPOTLIGHT)
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    let mut voters = Vec::new();
    while let WaitingFor::VoteChoice { player, .. } = runner.state().waiting_for {
        voters.push(player);
        for format in team_formats() {
            assert_refused(released_team_game(runner.state(), &format));
        }
        answer(&mut runner);
    }
    assert_eq!(voters, vec![P1, P2, P3]);
    assert!(may_dredge(&runner));
    for format in team_formats() {
        assert_refused(released_team_game(runner.state(), &format));
    }
}

/// CR 109.5: a game saved now loads while the other team separates or chooses, also when that is
/// the owner's team because P2 took the spell with Aethersnatch. So does one where each player
/// votes, teammates included.
#[test]
fn a_game_saved_now_loads_during_each_opponents_choices() {
    for (name, oracle, taken, asked) in [
        ("Make an Example", MAKE_AN_EXAMPLE, false, vec![P2, P3]),
        ("Make an Example", MAKE_AN_EXAMPLE, true, vec![P0, P1]),
        (
            "Seize the Spotlight",
            SEIZE_THE_SPOTLIGHT,
            false,
            vec![P2, P3],
        ),
        (
            "Seize the Spotlight",
            SEIZE_THE_SPOTLIGHT,
            true,
            vec![P0, P1],
        ),
        (
            "Capital Punishment",
            CAPITAL_PUNISHMENT,
            false,
            vec![P0, P1, P2, P3],
        ),
    ] {
        let mut scenario = two_headed_giant();
        for player in [P0, P0, P1, P1, P2, P2, P3, P3] {
            scenario.add_vanilla(player, 2, 2);
        }
        for player in [P0, P1, P2, P3] {
            stinkweed_imp(&mut scenario, player);
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, false, oracle)
            .id();
        let snatch = instant(&mut scenario, P2, "Aethersnatch", AETHERSNATCH);
        let mut runner = scenario.build();
        runner.cast(spell).commit();
        if taken {
            pass_priority_to(&mut runner, P2);
            runner.cast(snatch).target_object(spell).commit();
            resolve_top_through_priority(&mut runner);
        }
        resolve_top_through_priority(&mut runner);
        let mut seen = Vec::new();
        loop {
            restored(saved(runner.state()))
                .unwrap_or_else(|error| panic!("{name}, taken {taken}: {error}"));
            match runner.state().waiting_for {
                WaitingFor::SeparatePilesPartition { player, .. }
                | WaitingFor::VoteChoice { player, .. } => seen.push(player),
                WaitingFor::SeparatePilesChoice { .. } => {}
                _ => break,
            }
            answer(&mut runner);
        }
        assert_eq!(seen, asked, "{name}, taken {taken}");
        if name == "Seize the Spotlight" {
            assert!(may_dredge(&runner), "taken {taken}");
        }
    }
}
