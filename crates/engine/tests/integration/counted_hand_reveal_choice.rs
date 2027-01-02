//! "[A player] reveals N cards from their hand, you choose one of them, that
//! player discards it" (Blackmail and the cards with the same instruction).
//!
//! CR 701.20a + CR 608.2d: the revealing player picks which N cards to reveal and
//! only those become public. CR 608.2c: the controller then picks among exactly
//! the revealed cards, and an empty reveal leaves nothing to pick or discard.
//!
//! Every card is printed and built from its verbatim Oracle text, with its mana
//! cost set to zero unless the text reads it.

use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::types::ability::ObjectSelectionCardinality;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    PersistedGameState, PersistedRestoreFinalization, RevealChoicePurpose, WaitingFor,
    ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionOpportunityResponse, InteractionPresentationSurface, InteractionResponse,
    InteractionResponseSpec, InteractionSessionId, InteractionSubmission, SelectionConstraint,
};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const BLACKMAIL: &str = "Target player reveals three cards from their hand and you choose one of them. That player discards that card.";
const CABAL_INTERROGATOR: &str = "{X}{B}, {T}: Target player reveals X cards from their hand and you choose one of them. That player discards that card. Activate only as a sorcery.";
const BALA_GED_THIEF: &str = "Whenever this creature or another Ally you control enters, target player reveals a number of cards from their hand equal to the number of Allies you control. You choose one of them. That player discards that card.";
const DISCIPLE_OF_PHENAX: &str = "When this creature enters, target player reveals a number of cards from their hand equal to your devotion to black. You choose one of them. That player discards that card. (Each {B} in the mana costs of permanents you control counts toward your devotion to black.)";
const MIRES_TOLL: &str = "Target player reveals a number of cards from their hand equal to the number of Swamps you control. You choose one of them. That player discards that card.";
const KLAW: &str = "Sonic Attack — When Klaw enters, target player reveals a number of cards from their hand equal to one plus the number of creature cards in your graveyard. You choose one of them. That player discards that card.";
const THIEVING_SPRITE: &str = "Flying\nWhen this creature enters, target player reveals X cards from their hand, where X is the number of Faeries you control. You choose one of those cards. That player discards that card.";
const ACQUISITIONS_EXPERT: &str = "When this creature enters, target opponent reveals a number of cards from their hand equal to the number of creatures in your party. You choose one of those cards. That player discards that card. (Your party consists of up to one each of Cleric, Rogue, Warrior, and Wizard.)";
const NOGGIN_WHACK: &str = "Prowl {1}{B} (You may cast this for its prowl cost if you dealt combat damage to a player this turn with a Rogue.)\nTarget player reveals three cards from their hand. You choose two of them. That player discards those cards.";
const VIZKOPA_CONFESSOR: &str = "Extort (Whenever you cast a spell, you may pay {W/B}. If you do, each opponent loses 1 life and you gain that much life.)\nWhen this creature enters, pay any amount of life. Target opponent reveals that many cards from their hand. You choose one of them and exile it.";
const CACKLING_OBSERVER: &str = "Flying\nWhen this creature enters, target opponent reveals each nonland card in their hand. You choose one of those cards and exile it.\nWhen this creature leaves the battlefield, the exiled card's owner seeks a nonland card with lesser mana value than the exiled card.";
const WINGBRIGHT_THIEF: &str = "Flying\nWhen this creature enters, target opponent reveals each nonland card in their hand. You choose one of them. That card perpetually gains \"When you cast this spell, each opponent draws a card and gains 3 life.\"";
const CANNIBALIZE: &str = "Choose two target creatures controlled by the same player. Exile one of those creatures and put two +1/+1 counters on the other.";
const METALWORKER: &str =
    "{T}: Reveal any number of artifact cards in your hand. Add {C}{C} for each card revealed this way.";
const MURDER: &str = "Destroy target creature.";
const MEMORY_LEAK: &str = "Target opponent reveals their hand. You choose a nonland card from that player's graveyard or hand and exile it.\nCycling {1} ({1}, Discard this card: Draw a card.)";
const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";
const FOG: &str = "Prevent all combat damage that would be dealt this turn.";

const VANILLA: [(&str, i32, i32); 9] = [
    ("Grizzly Bears", 2, 2),
    ("Hill Giant", 3, 3),
    ("Gray Ogre", 2, 2),
    ("Craw Wurm", 6, 4),
    ("Scathe Zombies", 2, 2),
    ("Goblin Piker", 2, 1),
    ("Pearled Unicorn", 2, 2),
    ("Merfolk of the Pearl Trident", 1, 1),
    ("Mons's Goblin Raiders", 1, 1),
];

fn scenario(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn give_hand(scenario: &mut GameScenario, player: PlayerId, size: usize) -> Vec<ObjectId> {
    VANILLA[..size]
        .iter()
        .map(|&(name, power, toughness)| {
            scenario
                .add_creature_to_hand(player, name, power, toughness)
                .id()
        })
        .collect()
}

fn sorcery(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn creature(
    scenario: &mut GameScenario,
    (name, power, toughness): (&str, i32, i32),
    subtypes: &[&str],
    text: &str,
) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, name, power, toughness, text)
        .with_subtypes(subtypes.to_vec())
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn select(runner: &mut GameRunner, cards: &[ObjectId]) {
    try_select(runner, cards).expect("a legal selection is accepted");
}

fn try_select(
    runner: &mut GameRunner,
    cards: &[ObjectId],
) -> Result<(), engine::game::engine::EngineError> {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .map(|_| ())
}

/// Asserts that `owner` is asked to reveal exactly `count` cards and returns the
/// offered ones.
fn owner_prompt(runner: &GameRunner, owner: PlayerId, count: u32) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::RevealChoice {
            player,
            cards,
            optional: false,
            cardinality,
            purpose: RevealChoicePurpose::SelectCardsToReveal,
            ..
        } => {
            assert_eq!(*player, owner);
            assert_eq!(*cardinality, ObjectSelectionCardinality::Exactly { count });
            cards.clone()
        }
        other => panic!("{owner:?} must be asked which cards to reveal, got {other:?}"),
    }
}

/// Asserts that P0 is asked to choose exactly `count` cards and returns the offered
/// ones.
fn controller_prompt(runner: &GameRunner, count: usize) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count: asked,
            up_to: false,
            ..
        } => {
            assert_eq!((*player, *asked), (P0, count));
            cards.clone()
        }
        other => panic!("P0 must be asked to choose among the revealed cards, got {other:?}"),
    }
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().active_ability_continuation().is_none());
}

fn hand(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[usize::from(player.0)]
        .hand
        .iter()
        .copied()
        .collect()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// The names `viewer` sees for `cards`, hidden ones left out.
fn names_seen(runner: &GameRunner, viewer: PlayerId, cards: &[ObjectId]) -> Vec<String> {
    let view = filter_state_for_viewer(runner.state(), viewer);
    cards
        .iter()
        .map(|id| view.objects[id].name.clone())
        .filter(|name| name != HIDDEN_CARD_NAME)
        .collect()
}

/// CR 701.20a + CR 608.2d + CR 402.3: Blackmail's target picks three of five
/// cards, only those become public, and the caster picks among those three.
#[test]
fn blackmail_target_picks_the_revealed_cards_and_the_caster_picks_among_them() {
    let mut scenario = scenario(3);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, P1, 5);
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P1).resolve();

    assert_eq!(owner_prompt(&runner, P1, 3), cards);
    for viewer in [P0, P2] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        assert!(
            matches!(&view.waiting_for, WaitingFor::RevealChoice { cards, .. } if cards.is_empty()),
            "{:?}",
            view.waiting_for
        );
        assert!(names_seen(&runner, viewer, &cards).is_empty());
    }

    let revealed = [cards[2], cards[3], cards[4]];
    assert!(try_select(&mut runner, &revealed[..2]).is_err());
    assert!(try_select(&mut runner, &[cards[2], cards[3], cards[3]]).is_err());
    assert_eq!(owner_prompt(&runner, P1, 3), cards);
    select(&mut runner, &revealed);

    assert_eq!(controller_prompt(&runner, 1), revealed);
    for viewer in [P0, P2] {
        assert_eq!(
            names_seen(&runner, viewer, &cards),
            ["Gray Ogre", "Craw Wurm", "Scathe Zombies"]
        );
    }
    assert!(
        try_select(&mut runner, &[cards[0]]).is_err(),
        "an unrevealed card can't be chosen"
    );
    select(&mut runner, &[cards[3]]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, cards[3]), Zone::Graveyard);
    assert_eq!(hand(&runner, P1), [cards[0], cards[1], cards[2], cards[4]]);
}

/// CR 608.2c: with yourself as the target, one player answers both prompts.
#[test]
fn blackmail_on_yourself_asks_for_the_reveal_and_then_for_the_choice() {
    let mut scenario = scenario(2);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, P0, 4);
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P0).resolve();

    assert_eq!(owner_prompt(&runner, P0, 3), cards);
    select(&mut runner, &cards[1..]);
    assert_eq!(controller_prompt(&runner, 1), &cards[1..]);
    select(&mut runner, &[cards[2]]);

    assert_settled(&runner);
    assert_eq!(zone(&runner, cards[2]), Zone::Graveyard);
    assert_eq!(hand(&runner, P0), [cards[0], cards[1], cards[3]]);
}

/// Blackmail ruling: "If the player has less than 3 cards, all of them are
/// revealed." CR 609.3: with none, nothing is chosen or discarded.
#[test]
fn blackmail_against_three_cards_or_fewer_reveals_the_whole_hand() {
    for size in [3, 2, 0] {
        let mut scenario = scenario(2);
        let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
        let cards = give_hand(&mut scenario, P1, size);
        let mut runner = scenario.build();
        runner.cast(blackmail).target_player(P1).resolve();

        if let Some(&last) = cards.last() {
            assert_eq!(controller_prompt(&runner, 1), cards);
            assert_eq!(names_seen(&runner, P0, &cards).len(), size);
            select(&mut runner, &[last]);
            assert_eq!(zone(&runner, last), Zone::Graveyard);
        }
        assert_settled(&runner);
        assert_eq!(zone(&runner, blackmail), Zone::Graveyard);
        assert_eq!(hand(&runner, P1).len(), size.saturating_sub(1));
    }
}

/// CR 608.2c + CR 609.3: Mire's Toll with no Swamps reveals no cards, so there is
/// nothing to choose or discard. The cards an earlier Blackmail revealed and a card
/// in the caster's exile are not "them".
#[test]
fn mires_toll_without_swamps_chooses_and_discards_nothing() {
    for swamps in [0, 2] {
        let mut scenario = scenario(2);
        let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
        let mires_toll = sorcery(&mut scenario, "Mire's Toll", MIRES_TOLL);
        let exiled = scenario.add_creature_to_exile(P0, "Hill Giant", 3, 3).id();
        for _ in 0..swamps {
            scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);
        }
        let cards = give_hand(&mut scenario, P1, 5);
        let mut runner = scenario.build();
        runner.cast(blackmail).target_player(P1).resolve();
        owner_prompt(&runner, P1, 3);
        select(&mut runner, &cards[..3]);
        select(&mut runner, &[cards[0]]);
        assert_settled(&runner);

        runner.cast(mires_toll).target_player(P1).resolve();
        if swamps == 0 {
            assert_settled(&runner);
            assert_eq!(hand(&runner, P1), &cards[1..]);
        } else {
            owner_prompt(&runner, P1, 2);
            select(&mut runner, &cards[3..]);
            assert_eq!(controller_prompt(&runner, 1), &cards[3..]);
            select(&mut runner, &[cards[4]]);
            assert_settled(&runner);
            assert_eq!(hand(&runner, P1), &cards[1..4]);
        }
        assert_eq!(zone(&runner, mires_toll), Zone::Graveyard);
        assert_eq!(zone(&runner, exiled), Zone::Exile);
    }
}

/// Noggin Whack: "You choose two of them. That player discards those cards."
/// Ruling: with fewer than three cards "the player reveals all of them, you choose
/// all of them, and they're all discarded."
#[test]
fn noggin_whack_discards_both_chosen_cards() {
    let mut board = scenario(2);
    let noggin_whack = sorcery(&mut board, "Noggin Whack", NOGGIN_WHACK);
    let cards = give_hand(&mut board, P1, 5);
    let mut runner = board.build();
    runner.cast(noggin_whack).target_player(P1).resolve();
    owner_prompt(&runner, P1, 3);
    select(&mut runner, &cards[2..]);
    assert_eq!(controller_prompt(&runner, 2), &cards[2..]);
    select(&mut runner, &[cards[2], cards[4]]);
    assert_settled(&runner);
    assert_eq!(zone(&runner, cards[2]), Zone::Graveyard);
    assert_eq!(zone(&runner, cards[4]), Zone::Graveyard);
    assert_eq!(hand(&runner, P1), [cards[0], cards[1], cards[3]]);

    let mut board = scenario(2);
    let noggin_whack = sorcery(&mut board, "Noggin Whack", NOGGIN_WHACK);
    let cards = give_hand(&mut board, P1, 1);
    let mut runner = board.build();
    runner.cast(noggin_whack).target_player(P1).resolve();
    assert_eq!(controller_prompt(&runner, 1), cards);
    select(&mut runner, &cards);
    assert_settled(&runner);
    assert_eq!(zone(&runner, cards[0]), Zone::Graveyard);
}

/// CR 608.2h: each card's own count reaches the owner's prompt, then one revealed
/// card is discarded.
#[test]
fn each_printed_count_reaches_the_owners_prompt() {
    let put_in_play = |scenario: &mut GameScenario, name: &str| {
        let black = ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]);
        match name {
            "Cabal Interrogator" => {
                scenario.with_mana_pool(P0, vec![black; 3]);
                scenario
                    .add_creature_from_oracle(P0, name, 1, 1, CABAL_INTERROGATOR)
                    .with_subtypes(vec!["Zombie", "Wizard"])
                    .id()
            }
            // One creature card in the graveyard, plus one.
            "Klaw, Sonic Subjugator" => {
                scenario.add_creature_to_graveyard(P0, "Hill Giant", 3, 3);
                creature(scenario, (name, 2, 2), &["Human", "Rogue", "Villain"], KLAW)
            }
            // The Thief and Stonework Puma.
            "Bala Ged Thief" => {
                scenario
                    .add_creature(P0, "Stonework Puma", 2, 2)
                    .with_subtypes(vec!["Cat", "Ally"]);
                creature(
                    scenario,
                    (name, 2, 2),
                    &["Human", "Rogue", "Ally"],
                    BALA_GED_THIEF,
                )
            }
            // Its own {2}{B}{B}.
            "Disciple of Phenax" => {
                scenario.with_mana_pool(P0, vec![black; 4]);
                scenario
                    .add_creature_to_hand_from_oracle(P0, name, 1, 3, DISCIPLE_OF_PHENAX)
                    .with_subtypes(vec!["Human", "Cleric"])
                    .with_mana_cost(ManaCost::Cost {
                        shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                        generic: 2,
                    })
                    .id()
            }
            // The Sprite and Scryb Sprites.
            "Thieving Sprite" => {
                scenario
                    .add_creature_from_oracle(P0, "Scryb Sprites", 1, 1, "Flying")
                    .with_subtypes(vec!["Faerie"]);
                creature(
                    scenario,
                    (name, 1, 1),
                    &["Faerie", "Rogue"],
                    THIEVING_SPRITE,
                )
            }
            // A Rogue, alone in its party.
            "Acquisitions Expert" => creature(
                scenario,
                (name, 1, 2),
                &["Human", "Rogue"],
                ACQUISITIONS_EXPERT,
            ),
            other => unreachable!("{other}"),
        }
    };
    for (name, count) in [
        ("Cabal Interrogator", 2),
        ("Klaw, Sonic Subjugator", 2),
        ("Bala Ged Thief", 2),
        ("Disciple of Phenax", 2),
        ("Thieving Sprite", 2),
        ("Acquisitions Expert", 1),
    ] {
        let mut scenario = scenario(2);
        let card = put_in_play(&mut scenario, name);
        let cards = give_hand(&mut scenario, P1, 5);
        let mut runner = scenario.build();
        if name == "Cabal Interrogator" {
            runner
                .activate(card, 0)
                .x(count)
                .target_player(P1)
                .resolve();
        } else {
            runner.cast(card).target_player(P1).resolve();
        }

        assert_eq!(owner_prompt(&runner, P1, count), cards, "{name}");
        let revealed = &cards[5 - count as usize..];
        select(&mut runner, revealed);
        assert_eq!(controller_prompt(&runner, 1), revealed, "{name}");
        select(&mut runner, &[cards[4]]);
        assert_settled(&runner);
        assert_eq!(zone(&runner, cards[4]), Zone::Graveyard, "{name}");
        assert_eq!(hand(&runner, P1), &cards[..4], "{name}");
    }
}

/// Vizkopa Confessor: "pay any amount of life. Target opponent reveals that many
/// cards from their hand. You choose one of them and exile it." Ruling: paying 0
/// life is allowed and then "no cards are revealed or exiled".
#[test]
fn vizkopa_confessor_reveals_as_many_cards_as_life_was_paid() {
    for paid in [2, 0] {
        let mut scenario = scenario(2);
        let confessor = creature(
            &mut scenario,
            ("Vizkopa Confessor", 1, 3),
            &["Human", "Cleric"],
            VIZKOPA_CONFESSOR,
        );
        let cards = give_hand(&mut scenario, P1, 4);
        let mut runner = scenario.build();
        runner.cast(confessor).target_player(P1).resolve();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::PayAmountChoice { player: P0, .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::SubmitPayAmount { amount: paid })
            .expect("any amount of life can be paid");

        if paid > 0 {
            assert_eq!(owner_prompt(&runner, P1, paid), cards);
            select(&mut runner, &cards[2..]);
            assert_eq!(controller_prompt(&runner, 1), &cards[2..]);
            select(&mut runner, &[cards[3]]);
            assert_eq!(zone(&runner, cards[3]), Zone::Exile);
            assert_eq!(hand(&runner, P1), &cards[..3]);
        } else {
            assert_eq!(hand(&runner, P1), cards);
            assert!(names_seen(&runner, P0, &cards).is_empty());
            assert!(runner.state().exile.is_empty());
        }
        assert_settled(&runner);
        assert_eq!(runner.life(P0), 20 - paid as i32);
    }
}

/// CR 800.4a + CR 609.3: the target leaves the game while picking the cards to
/// reveal, or while the caster picks among them. Nothing is left to choose or
/// discard, and the spell finishes for the players still in the game.
#[test]
fn blackmail_finishes_when_its_target_leaves_the_game() {
    for reveals_first in [false, true] {
        let mut scenario = scenario(3);
        let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
        let own = give_hand(&mut scenario, P0, 2);
        let cards = give_hand(&mut scenario, P1, 5);
        let mut runner = scenario.build();
        runner.cast(blackmail).target_player(P1).resolve();
        owner_prompt(&runner, P1, 3);
        if reveals_first {
            select(&mut runner, &cards[..3]);
            assert_eq!(controller_prompt(&runner, 1), &cards[..3]);
        }

        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("a player may concede at any time");

        assert_settled(&runner);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player != P1)
        );
        assert_eq!(zone(&runner, blackmail), Zone::Graveyard);
        assert_eq!(hand(&runner, P0), own);
    }
}

/// `player` concedes; returns how many times `spell` was reported resolved.
fn concede(runner: &mut GameRunner, player: PlayerId, spell: ObjectId) -> usize {
    let result = runner
        .act(GameAction::Concede { player_id: player })
        .expect("a player may concede at any time");
    times_resolved(&result.events, spell)
}

fn times_resolved(events: &[GameEvent], spell: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell),
        )
        .count()
}

/// The spell finished: nothing is parked, a player still in the game has priority,
/// and the state survives the engine's save and restore.
fn assert_settled_and_restorable(runner: &GameRunner) {
    assert_settled(runner);
    let state = runner.state();
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty());
    let WaitingFor::Priority { player } = state.waiting_for else {
        unreachable!("settled")
    };
    assert!(!state.players[usize::from(player.0)].is_eliminated);
    restored(runner);
}

/// The game as the engine's save and restore gives it back.
fn restored(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    GameRunner::from_state(state)
}

/// CR 800.4a + CR 608.2m + CR 117.2e: the caster targets themselves and leaves the
/// game while picking the cards to reveal. Blackmail and the hand leave with them,
/// and the spell still finishes before anyone gets priority.
#[test]
fn blackmail_on_yourself_finishes_when_you_leave_the_game() {
    let mut scenario = scenario(3);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, P0, 4);
    let others = [P1, P2].map(|player| (player, give_hand(&mut scenario, player, 2)));
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P0).resolve();
    assert_eq!(owner_prompt(&runner, P0, 3), cards);

    let resolved = concede(&mut runner, P0, blackmail);

    assert_settled_and_restorable(&runner);
    assert_eq!(resolved, 1);
    for (player, kept) in others {
        assert_eq!(hand(&runner, player), kept);
    }
}

/// CR 800.4a + CR 608.2m + CR 117.2e: the caster leaves the game while the target
/// picks the cards to reveal, then the target leaves too. The spell finishes for
/// the two players still in the game.
#[test]
fn blackmail_finishes_when_its_caster_and_then_its_target_leave_the_game() {
    let mut scenario = scenario(4);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, P1, 5);
    let others = [P2, P3].map(|player| (player, give_hand(&mut scenario, player, 2)));
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P1).resolve();
    assert_eq!(concede(&mut runner, P0, blackmail), 0);
    assert_eq!(owner_prompt(&runner, P1, 3), cards);

    let resolved = concede(&mut runner, P1, blackmail);

    assert_settled_and_restorable(&runner);
    assert_eq!(resolved, 1);
    for (player, kept) in others {
        assert_eq!(hand(&runner, player), kept);
    }
}

/// CR 608.2m + CR 800.4g + CR 800.4h: the caster leaves the game while the target
/// picks the cards to reveal. The target still reveals three, the next player in
/// turn order names who chooses in the caster's place, and that card is discarded.
#[test]
fn blackmail_goes_on_with_a_substitute_when_only_its_caster_leaves_the_game() {
    let mut scenario = scenario(3);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, P1, 5);
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P1).resolve();
    assert_eq!(concede(&mut runner, P0, blackmail), 0);
    assert_eq!(owner_prompt(&runner, P1, 3), cards);

    select(&mut runner, &cards[1..4]);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseFromZoneOpponentChooser {
                player: P1,
                candidates,
                purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
                ..
            } if *candidates == [P1, P2]
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: P2 })
        .expect("any player still in the game can be named");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice {
                player: P2,
                cards: offered,
                count: 1,
                up_to: false,
                ..
            } if *offered == cards[1..4]
        ),
        "{:?}",
        runner.state().waiting_for
    );
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![cards[2]],
        })
        .expect("the substitute chooses a revealed card");

    assert_settled_and_restorable(&runner);
    assert_eq!(times_resolved(&result.events, blackmail), 1);
    assert_eq!(zone(&runner, cards[2]), Zone::Graveyard);
    assert_eq!(hand(&runner, P1), [cards[0], cards[1], cards[3], cards[4]]);
}

/// Asserts that `elector` is asked which of `candidates` chooses in the departed
/// caster's place.
fn assert_election(runner: &GameRunner, elector: PlayerId, candidates: &[PlayerId]) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseFromZoneOpponentChooser {
                player,
                candidates: offered,
                purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
                ..
            } if *player == elector && offered == candidates
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

/// Asserts that `chooser` is asked to choose exactly one of `offered`.
fn assert_pick(runner: &GameRunner, chooser: PlayerId, offered: &[ObjectId]) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count: 1,
                up_to: false,
                ..
            } if *player == chooser && cards == offered
        ),
        "{chooser:?} must choose among {offered:?}, got {:?}",
        runner.state().waiting_for
    );
}

/// Players with the cards they hold.
type Hands = Vec<(PlayerId, Vec<ObjectId>)>;

/// Four players: P0 casts Blackmail on `target` and leaves the game, `target`
/// reveals the middle three of five cards, and P1 is asked who chooses. Returns the
/// spell, `target`'s cards and the two-card hands of the two others.
fn blackmail_at_the_election(target: PlayerId) -> (GameRunner, ObjectId, Vec<ObjectId>, Hands) {
    let mut scenario = scenario(4);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, target, 5);
    let others = [P1, P2, P3]
        .into_iter()
        .filter(|&player| player != target)
        .map(|player| (player, give_hand(&mut scenario, player, 2)))
        .collect();
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(target).resolve();
    assert_eq!(concede(&mut runner, P0, blackmail), 0);
    assert_eq!(owner_prompt(&runner, target, 3), cards);
    select(&mut runner, &cards[1..4]);
    assert_election(&runner, P1, &[P1, P2, P3]);
    (runner, blackmail, cards, others)
}

/// CR 800.4a + CR 608.2d + CR 609.3: the caster leaves, the target reveals, and the
/// target leaves while the substitute chooses. The revealed cards left with them, so
/// nothing is chosen or discarded and the spell finishes.
#[test]
fn blackmail_finishes_when_its_target_leaves_during_the_substitutes_pick() {
    let (mut runner, blackmail, cards, others) = blackmail_at_the_election(P1);
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: P3 })
        .expect("any player still in the game can be named");
    assert_pick(&runner, P3, &cards[1..4]);

    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        let resolved = concede(&mut runner, P1, blackmail);

        assert_settled_and_restorable(&runner);
        assert_eq!(resolved, 1);
        for (player, kept) in &others {
            assert_eq!(hand(&runner, *player), *kept);
        }
    }
}

/// CR 800.4a + CR 608.2d + CR 609.3: the target leaves one prompt earlier, while
/// naming who chooses in the departed caster's place.
#[test]
fn blackmail_finishes_when_its_target_leaves_while_naming_a_substitute() {
    let (runner, blackmail, _, others) = blackmail_at_the_election(P1);

    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        let resolved = concede(&mut runner, P1, blackmail);

        assert_settled_and_restorable(&runner);
        assert_eq!(resolved, 1);
        for (player, kept) in &others {
            assert_eq!(hand(&runner, *player), *kept);
        }
    }
}

/// CR 800.4g + CR 800.4h: the player naming the substitute leaves, but the revealed
/// cards are still in the game. The next player in turn order names one of the
/// players left, and that player's choice is discarded.
#[test]
fn blackmail_holds_a_new_election_when_the_player_naming_a_substitute_leaves() {
    let (mut runner, blackmail, cards, others) = blackmail_at_the_election(P2);

    assert_eq!(concede(&mut runner, P1, blackmail), 0);

    assert_election(&runner, P2, &[P2, P3]);
    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        runner
            .act(GameAction::ChooseZoneOpponentChooser { opponent: P3 })
            .expect("any player still in the game can be named");
        assert_pick(&runner, P3, &cards[1..4]);
        let result = runner
            .act(GameAction::SelectCards {
                cards: vec![cards[3]],
            })
            .expect("the substitute chooses a revealed card");

        assert_settled_and_restorable(&runner);
        assert_eq!(times_resolved(&result.events, blackmail), 1);
        assert_eq!(zone(&runner, cards[3]), Zone::Graveyard);
        assert_eq!(hand(&runner, P2), [cards[0], cards[1], cards[2], cards[4]]);
        assert_eq!(hand(&runner, P3), others[1].1);
    }
}

/// Answers the election with `named`, whose choice of `chosen` among `offered` is
/// discarded from `target`'s five `cards`. The spell finishes once.
fn substitute_chooses(
    runner: &mut GameRunner,
    spell: ObjectId,
    named: PlayerId,
    offered: &[ObjectId],
    chosen: ObjectId,
    (target, cards): (PlayerId, &[ObjectId]),
) {
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: named })
        .expect("any player still in the game can be named");
    assert_pick(runner, named, offered);
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("the substitute chooses a revealed card");

    assert_settled_and_restorable(runner);
    assert_eq!(times_resolved(&result.events, spell), 1);
    assert_eq!(zone(runner, chosen), Zone::Graveyard);
    let kept: Vec<ObjectId> = cards.iter().copied().filter(|&id| id != chosen).collect();
    assert_eq!(hand(runner, target), kept);
}

/// CR 608.2m + CR 800.4g + CR 800.4h: the caster leaves, a substitute is named, and
/// the substitute leaves with the revealed cards still there. Another player is named,
/// and their choice is discarded.
#[test]
fn blackmail_names_another_substitute_when_the_first_leaves_during_the_pick() {
    let (mut runner, blackmail, cards, others) = blackmail_at_the_election(P2);
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: P3 })
        .expect("any player still in the game can be named");
    assert_pick(&runner, P3, &cards[1..4]);

    assert_eq!(concede(&mut runner, P3, blackmail), 0);

    assert_election(&runner, P1, &[P1, P2]);
    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        substitute_chooses(
            &mut runner,
            blackmail,
            P1,
            &cards[1..4],
            cards[2],
            (P2, &cards),
        );
        assert_eq!(hand(&runner, P1), others[0].1);
    }
}

/// CR 608.2m + CR 800.4g + CR 800.4h: the caster leaves at their own pick, after the
/// reveal. The next player in turn order names who chooses instead. With one player
/// naming and leaving too, the election is held again.
#[test]
fn blackmail_names_a_substitute_when_its_caster_leaves_during_the_pick() {
    let mut scenario = scenario(4);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, P2, 5);
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P2).resolve();
    select(&mut runner, &cards[1..4]);
    assert_pick(&runner, P0, &cards[1..4]);

    assert_eq!(concede(&mut runner, P0, blackmail), 0);
    assert_election(&runner, P1, &[P1, P2, P3]);

    for elector_leaves in [false, true] {
        let mut runner = restored(&runner);
        if elector_leaves {
            assert_eq!(concede(&mut runner, P1, blackmail), 0);
            assert_election(&runner, P2, &[P2, P3]);
        }
        substitute_chooses(
            &mut runner,
            blackmail,
            P3,
            &cards[1..4],
            cards[3],
            (P2, &cards),
        );
    }
}

/// CR 800.4a + CR 609.3: the caster targeted themselves and leaves at the pick. The
/// revealed cards left with them, so nobody is asked to choose and the spell finishes.
#[test]
fn blackmail_on_yourself_finishes_when_you_leave_during_the_pick() {
    let mut scenario = scenario(3);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut scenario, P0, 4);
    let others = [P1, P2].map(|player| (player, give_hand(&mut scenario, player, 2)));
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P0).resolve();
    select(&mut runner, &cards[..3]);
    assert_pick(&runner, P0, &cards[..3]);

    let resolved = concede(&mut runner, P0, blackmail);

    assert_settled_and_restorable(&runner);
    assert_eq!(resolved, 1);
    for (player, kept) in others {
        assert_eq!(hand(&runner, player), kept);
    }
}

/// CR 608.2m + CR 800.4g: the same departure for a choice among permanents. A
/// substitute chooses which of Cannibalize's targets is exiled, and the other gets
/// the counters.
#[test]
fn cannibalize_names_a_substitute_when_its_caster_leaves_during_the_pick() {
    let mut scenario = scenario(3);
    let cannibalize = sorcery(&mut scenario, "Cannibalize", CANNIBALIZE);
    let targets = [("Hill Giant", 3, 3), ("Craw Wurm", 6, 4)]
        .map(|(name, power, toughness)| scenario.add_creature(P1, name, power, toughness).id());
    let mut runner = scenario.build();
    runner.cast(cannibalize).target_objects(&targets).resolve();
    assert_pick(&runner, P0, &targets);

    assert_eq!(concede(&mut runner, P0, cannibalize), 0);

    assert_election(&runner, P1, &[P1, P2]);
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: P2 })
        .expect("any player still in the game can be named");
    assert_pick(&runner, P2, &targets);
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![targets[1]],
        })
        .expect("the substitute chooses a creature");
    assert_settled_and_restorable(&runner);
    assert_eq!(times_resolved(&result.events, cannibalize), 1);
    assert_eq!(zone(&runner, targets[1]), Zone::Exile);
    let kept = &runner.state().objects[&targets[0]];
    assert_eq!(
        kept.counters(Reader::Outside).get(&CounterType::Plus1Plus1),
        Some(&2)
    );
}

/// CR 800.4a + CR 608.2d + CR 609.3: Wingbright Thief's target leaves while its
/// controller chooses among the revealed cards. "That card" names nothing, so no
/// other card, nor the Thief itself, gains the trigger.
#[test]
fn wingbright_thief_grants_nothing_when_its_target_leaves_during_the_pick() {
    let mut scenario = scenario(3);
    let thief = creature(
        &mut scenario,
        ("Wingbright Thief", 2, 2),
        &["Bird", "Glimmer"],
        WINGBRIGHT_THIEF,
    );
    scenario.add_land_to_hand(P1, "Forest");
    let bears = scenario
        .add_creature_to_hand(P1, "Grizzly Bears", 2, 2)
        .id();
    let fog = scenario
        .add_spell_to_hand_from_oracle(P1, "Fog", true, FOG)
        .id();
    let kept = [P0, P2].map(|player| give_hand(&mut scenario, player, 1)[0]);
    let mut runner = scenario.build();
    runner.cast(thief).target_player(P1).resolve();
    assert_eq!(controller_prompt(&runner, 1), [bears, fog]);

    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        concede(&mut runner, P1, thief);

        assert_settled_and_restorable(&runner);
        assert_eq!(zone(&runner, thief), Zone::Battlefield);
        for (player, card) in [P0, P2].into_iter().zip(kept) {
            assert_eq!(hand(&runner, player), [card]);
        }
        for id in [thief, kept[0], kept[1]] {
            assert!(runner.state().objects[&id].perpetual_mods.is_empty());
        }
    }
}

/// P0's `spell` is on the stack; P1 gains control of it with `commandeer` and keeps
/// its target, and it resolves until a player is asked something.
fn resolve_under_the_thief(runner: &mut GameRunner, spell: ObjectId, commandeer: ObjectId) {
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner.cast(commandeer).target_object(spell).commit();
    for _ in 0..12 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player: P1, .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            _ => break,
        };
        runner.act(action).expect("the action is accepted");
    }
    assert_eq!(zone(runner, commandeer), Zone::Graveyard);
    assert_eq!(runner.state().objects[&spell].controller, P1);
}

/// Three players: P0 casts Blackmail on P2, who holds five cards, P1 gains control
/// of it with Commandeer and keeps its target, and P2 is asked which three to reveal.
fn commandeered_blackmail_at_the_reveal() -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = scenario(3);
    let blackmail = sorcery(&mut scenario, "Blackmail", BLACKMAIL);
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let cards = give_hand(&mut scenario, P2, 5);
    let mut runner = scenario.build();
    runner.cast(blackmail).target_player(P2).commit();
    resolve_under_the_thief(&mut runner, blackmail, commandeer);
    assert_eq!(owner_prompt(&runner, P2, 3), cards);
    (runner, blackmail, cards)
}

/// CR 800.4a + CR 109.5: the player who took control of Blackmail leaves while its
/// target picks the cards to reveal. The spell is its caster's again, so "you choose
/// one of them" asks the caster, and exactly that card is discarded.
#[test]
fn blackmails_caster_chooses_when_the_thief_leaves_during_the_reveal() {
    let (mut runner, blackmail, cards) = commandeered_blackmail_at_the_reveal();

    assert_eq!(concede(&mut runner, P1, blackmail), 0);

    assert_eq!(runner.state().objects[&blackmail].controller, P0);
    assert_eq!(zone(&runner, blackmail), Zone::Stack);
    assert_eq!(owner_prompt(&runner, P2, 3), cards);
    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        select(&mut runner, &cards[2..]);
        assert_pick(&runner, P0, &cards[2..]);
        let result = runner
            .act(GameAction::SelectCards {
                cards: vec![cards[3]],
            })
            .expect("the caster chooses a revealed card");

        assert_settled_and_restorable(&runner);
        assert_eq!(times_resolved(&result.events, blackmail), 1);
        assert_eq!(zone(&runner, blackmail), Zone::Graveyard);
        assert_eq!(zone(&runner, cards[3]), Zone::Graveyard);
        assert_eq!(hand(&runner, P2), [cards[0], cards[1], cards[2], cards[4]]);
    }
}

/// CR 800.4a + CR 109.5: the same departure one prompt later. The choice the player
/// who took control had open passes to the caster, over the same revealed cards.
#[test]
fn blackmails_caster_takes_over_the_pick_when_the_thief_leaves() {
    let (mut runner, blackmail, cards) = commandeered_blackmail_at_the_reveal();
    select(&mut runner, &cards[2..]);
    assert_pick(&runner, P1, &cards[2..]);

    assert_eq!(concede(&mut runner, P1, blackmail), 0);

    assert_pick(&runner, P0, &cards[2..]);
    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        let result = runner
            .act(GameAction::SelectCards {
                cards: vec![cards[4]],
            })
            .expect("the caster chooses a revealed card");

        assert_settled_and_restorable(&runner);
        assert_eq!(times_resolved(&result.events, blackmail), 1);
        assert_eq!(zone(&runner, cards[4]), Zone::Graveyard);
        assert_eq!(hand(&runner, P2), &cards[..4]);
    }
}

/// CR 800.4a + CR 109.5: Memory Leak's caster takes over the thief's pick too. The
/// cards offered, from the target's graveyard as well as the revealed hand, are still
/// in the game, and the chosen one is exiled.
#[test]
fn memory_leaks_caster_takes_over_the_pick_from_the_targets_graveyard_and_hand() {
    let mut scenario = scenario(3);
    let memory_leak = sorcery(&mut scenario, "Memory Leak", MEMORY_LEAK);
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let kept = give_hand(&mut scenario, P2, 2);
    let buried = [("Craw Wurm", 6, 4), ("Scathe Zombies", 2, 2)].map(|(name, power, toughness)| {
        scenario
            .add_creature_to_graveyard(P2, name, power, toughness)
            .id()
    });
    let mut runner = scenario.build();
    runner.cast(memory_leak).target_player(P2).commit();
    resolve_under_the_thief(&mut runner, memory_leak, commandeer);
    let offered = [buried[0], buried[1], kept[0], kept[1]];
    assert_pick(&runner, P1, &offered);

    assert_eq!(concede(&mut runner, P1, memory_leak), 0);

    assert_pick(&runner, P0, &offered);
    let copy = restored(&runner);
    for mut runner in [runner, copy] {
        let result = runner
            .act(GameAction::SelectCards {
                cards: vec![buried[1]],
            })
            .expect("the caster chooses a card from the target's graveyard");

        assert_settled_and_restorable(&runner);
        assert_eq!(times_resolved(&result.events, memory_leak), 1);
        assert_eq!(zone(&runner, buried[1]), Zone::Exile);
        assert_eq!(zone(&runner, buried[0]), Zone::Graveyard);
        assert_eq!(hand(&runner, P2), kept);
    }
}

/// `actor`'s one interaction must be a selection of `min..=max` cards over exactly
/// `offered`; submits `chosen` through it.
fn submit_cards(
    runner: &mut GameRunner,
    actor: PlayerId,
    (min, max): (u32, u32),
    offered: &[ObjectId],
    chosen: &[ObjectId],
) -> bool {
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("counted-hand-reveal".into()),
    )
    .expect("the interaction authority binds");
    let filtered = filter_state_for_viewer(runner.state(), actor);
    let view = derive_viewer_interaction(runner.state(), &filtered, actor);
    let [opportunity] = view.opportunities.as_slice() else {
        panic!("expected one interaction, got {:?}", view.opportunities);
    };
    let InteractionOpportunityResponse::Schema {
        spec: InteractionResponseSpec::Select { constraint, .. },
        candidates,
    } = &opportunity.response
    else {
        panic!("expected a card selection, got {:?}", opportunity.response);
    };
    assert_eq!(*constraint, SelectionConstraint::Count { min, max });
    let object_of = |surfaces: &[InteractionPresentationSurface]| {
        surfaces.iter().find_map(|surface| match surface {
            InteractionPresentationSurface::Object { reference, .. } => {
                reference.parse().ok().map(ObjectId)
            }
            _ => None,
        })
    };
    let objects: Vec<ObjectId> = candidates
        .iter()
        .filter_map(|choice| object_of(&choice.surfaces))
        .collect();
    assert_eq!(objects, offered);
    let choice_ids = chosen
        .iter()
        .map(|card| {
            candidates
                .iter()
                .find(|choice| object_of(&choice.surfaces) == Some(*card))
                .expect("the card is offered")
                .id
                .clone()
        })
        .collect();
    let submission = InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Select { choice_ids },
    };
    submit_interaction(runner.state_mut(), actor, submission).is_ok()
}

/// CR 701.20a + CR 608.2d: a client is offered the hand itself, not a bounded list
/// of ready-made selections, so every legal reveal can be submitted.
#[test]
fn any_legal_reveal_can_be_submitted_through_the_interaction_projection() {
    let mut board = scenario(2);
    let blackmail = sorcery(&mut board, "Blackmail", BLACKMAIL);
    let cards = give_hand(&mut board, P1, 9);
    let mut runner = board.build();
    runner.cast(blackmail).target_player(P1).resolve();
    owner_prompt(&runner, P1, 3);
    assert!(!submit_cards(&mut runner, P1, (3, 3), &cards, &cards[7..]));
    assert!(submit_cards(&mut runner, P1, (3, 3), &cards, &cards[6..]));
    assert_eq!(controller_prompt(&runner, 1), &cards[6..]);

    let mut board = scenario(2);
    let metalworker = board
        .add_creature_from_oracle(P0, "Metalworker", 1, 2, METALWORKER)
        .as_artifact()
        .id();
    let artifacts: Vec<ObjectId> = [
        ("Phyrexian Walker", 0, 3),
        ("Memnite", 1, 1),
        ("Obsianus Golem", 4, 6),
    ]
    .into_iter()
    .map(|(name, power, toughness)| {
        board
            .add_creature_to_hand(P0, name, power, toughness)
            .as_artifact()
            .id()
    })
    .collect();
    let mut runner = board.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: metalworker,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("Metalworker's ability can be activated");
    assert!(submit_cards(
        &mut runner,
        P0,
        (0, 3),
        &artifacts,
        &artifacts[1..]
    ));
    assert_settled(&runner);
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        4
    );
}

/// CR 701.20a + CR 608.2c + CR 609.3: Cackling Observer and Wingbright Thief choose
/// among the revealed nonland cards. A hand of lands leaves nothing to choose, and
/// neither a card in the caster's exile nor the source takes its place.
#[test]
fn nonland_reveal_offers_only_the_revealed_cards() {
    for (card, text) in [
        (("Cackling Observer", 3, 1), CACKLING_OBSERVER),
        (("Wingbright Thief", 2, 2), WINGBRIGHT_THIEF),
    ] {
        let mut scenario = scenario(3);
        let source = creature(&mut scenario, card, &[], text);
        let exiled = scenario.add_creature_to_exile(P0, "Hill Giant", 3, 3).id();
        let land = scenario.add_land_to_hand(P1, "Forest").id();
        let mut runner = scenario.build();
        runner.cast(source).target_player(P1).resolve();

        assert_settled(&runner);
        assert_eq!(zone(&runner, source), Zone::Battlefield);
        assert_eq!(hand(&runner, P1), [land]);
        assert_eq!(
            runner.state().exile.iter().copied().collect::<Vec<_>>(),
            [exiled]
        );
        for id in [source, exiled, land] {
            assert!(runner.state().objects[&id].perpetual_mods.is_empty());
        }
    }
}

/// Cackling Observer: the chosen card is exiled, and when the Observer leaves the
/// battlefield that card's owner, not the Observer's controller, seeks a nonland
/// card with lesser mana value.
#[test]
fn cackling_observer_exiles_the_choice_and_its_owner_seeks() {
    let mana_value = |generic: u32| ManaCost::Cost {
        shards: vec![],
        generic,
    };
    let mut scenario = scenario(3);
    let observer = creature(
        &mut scenario,
        ("Cackling Observer", 3, 1),
        &["Imp"],
        CACKLING_OBSERVER,
    );
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let land = scenario.add_land_to_hand(P1, "Forest").id();
    let bears = scenario
        .add_creature_to_hand(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(mana_value(2))
        .id();
    let giant = scenario
        .add_creature_to_hand(P1, "Hill Giant", 3, 3)
        .with_mana_cost(mana_value(4))
        .id();
    let sought = scenario
        .add_creature_to_library_top(P1, "Gray Ogre", 2, 2)
        .with_mana_cost(mana_value(3))
        .id();
    scenario
        .add_creature_to_library_top(P1, "Craw Wurm", 6, 4)
        .with_mana_cost(mana_value(6));
    scenario.add_land_to_library_top(P1, "Mountain");
    scenario
        .add_creature_to_library_top(P0, "Scathe Zombies", 2, 2)
        .with_mana_cost(mana_value(3));
    let mut runner = scenario.build();
    runner.cast(observer).target_player(P1).resolve();
    assert_eq!(controller_prompt(&runner, 1), [bears, giant]);
    select(&mut runner, &[giant]);
    assert_settled(&runner);
    assert_eq!(zone(&runner, giant), Zone::Exile);
    assert_eq!(hand(&runner, P1), [land, bears]);

    runner.cast(murder).target_object(observer).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(zone(&runner, observer), Zone::Graveyard);
    assert_eq!(hand(&runner, P1), [land, bears, sought]);
    assert!(hand(&runner, P0).is_empty());
}

/// Wingbright Thief: the chosen card stays in its owner's hand with the granted
/// trigger, so when P1 casts it P1's opponents each draw a card and gain 3 life.
#[test]
fn wingbright_thief_grants_the_trigger_to_the_chosen_card() {
    let mut scenario = scenario(3);
    let thief = creature(
        &mut scenario,
        ("Wingbright Thief", 2, 2),
        &["Bird", "Glimmer"],
        WINGBRIGHT_THIEF,
    );
    let land = scenario.add_land_to_hand(P1, "Forest").id();
    let bears = scenario
        .add_creature_to_hand(P1, "Grizzly Bears", 2, 2)
        .id();
    let fog = scenario
        .add_spell_to_hand_from_oracle(P1, "Fog", true, FOG)
        .with_mana_cost(ManaCost::zero())
        .id();
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Hill Giant", "Craw Wurm"]);
    }
    let mut runner = scenario.build();
    runner.cast(thief).target_player(P1).resolve();
    assert_eq!(controller_prompt(&runner, 1), [bears, fog]);
    select(&mut runner, &[fog]);
    assert_settled(&runner);
    assert_eq!(hand(&runner, P1), [land, bears, fog]);

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    runner.cast(fog).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, fog), Zone::Graveyard);
    assert_eq!(
        [P0, P1, P2].map(|player| (runner.life(player), hand(&runner, player).len())),
        [(23, 1), (20, 2), (23, 1)]
    );
}
