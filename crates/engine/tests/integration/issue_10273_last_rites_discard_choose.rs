//! Regression for GitHub issue #10273 — Last Rites' hand choice cardinality
//! must follow the number of cards actually discarded.
//!
//! Oracle text (Last Rites, {2}{B} Sorcery):
//!   "Discard any number of cards. Target player reveals their hand, then you
//!   choose a nonland card from it for each card discarded this way. That
//!   player discards those cards."
//!
//! CR 608.2c: the instructions are followed in order, so the count of the
//! choice is the number of cards the first sentence discarded — lands
//! included — while "nonland" restricts only which cards may be chosen.
//! CR 609.3: with fewer eligible cards than discarded ones, the caster chooses
//! all of them. Every test casts the printed spell through the public action
//! pipeline with a declared target and answers each prompt with public actions.

use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::ObjectSelectionCardinality;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{shared_card_db, submit_cards};

const LAST_RITES: &str = "Discard any number of cards. Target player reveals their hand, then you choose a nonland card from it for each card discarded this way. That player discards those cards.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("these tests load real cards from the integration card data")
}

struct Table {
    runner: GameRunner,
    spell: ObjectId,
    caster_hand: Vec<ObjectId>,
    target_hand: Vec<ObjectId>,
}

/// P0 holds Last Rites plus `caster_cards`; P1 holds `target_cards`. All cards
/// other than Last Rites are real fixture cards with their printed types.
fn table(caster_cards: &[&str], target_cards: &[&str]) -> Table {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Last Rites", false, LAST_RITES)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        })
        .id();
    let caster_hand = caster_cards
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db()))
        .collect();
    let target_hand = target_cards
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db()))
        .collect();
    Table {
        runner: scenario.build(),
        spell,
        caster_hand,
        target_hand,
    }
}

impl Table {
    /// Cast Last Rites targeting P1 and resolve it up to the caster's discard.
    fn cast_and_discard(&mut self, discards: &[ObjectId]) -> Vec<GameEvent> {
        self.runner.cast(self.spell).target_player(P1).commit();
        self.runner.resolve_top();
        match &self.runner.state().waiting_for {
            WaitingFor::DiscardChoice {
                player,
                cards,
                up_to,
                ..
            } => {
                assert_eq!(*player, P0, "the caster discards first");
                assert!(*up_to, "\"any number\" admits fewer than all cards");
                let mut eligible = cards.clone();
                eligible.sort();
                let mut held = self.caster_hand.clone();
                held.sort();
                assert_eq!(
                    eligible, held,
                    "every card in the caster's hand may be discarded"
                );
            }
            other => panic!("expected the caster's discard choice, got {other:?}"),
        }
        self.runner
            .act(GameAction::SelectCards {
                cards: discards.to_vec(),
            })
            .expect("the caster's discard is legal")
            .events
    }

    /// Answer the post-reveal choice and return the resulting events.
    fn choose(&mut self, picks: &[ObjectId]) -> Vec<GameEvent> {
        self.runner
            .act(GameAction::SelectCards {
                cards: picks.to_vec(),
            })
            .expect("the caster's choice is legal")
            .events
    }

    fn hand(&self, player: PlayerId) -> Vec<ObjectId> {
        let mut hand: Vec<_> = self.runner.state().players[player.0 as usize]
            .hand
            .iter()
            .copied()
            .collect();
        hand.sort();
        hand
    }

    fn in_graveyard(&self, id: ObjectId) -> bool {
        self.runner.state().objects[&id].zone == Zone::Graveyard
    }

    fn assert_spell_finished(&self) {
        assert!(
            matches!(self.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "Last Rites finishes resolving, got {:?}",
            self.runner.state().waiting_for
        );
        assert!(self.runner.state().stack.is_empty());
        assert!(self.in_graveyard(self.spell));
    }
}

fn assert_reveal_choice(
    runner: &GameRunner,
    expected_cards: &[ObjectId],
    expected: ObjectSelectionCardinality,
) {
    match &runner.state().waiting_for {
        WaitingFor::RevealChoice {
            player,
            cards,
            cardinality,
            ..
        } => {
            assert_eq!(*player, P0, "the caster chooses from the revealed hand");
            let mut cards = cards.clone();
            cards.sort();
            let mut expected_cards = expected_cards.to_vec();
            expected_cards.sort();
            assert_eq!(cards, expected_cards, "only nonland cards may be chosen");
            assert_eq!(*cardinality, expected);
        }
        other => panic!("expected the caster's reveal choice, got {other:?}"),
    }
}

fn reveals_hand(events: &[GameEvent], player: PlayerId, hand: &[ObjectId]) -> bool {
    events.iter().any(|event| match event {
        GameEvent::CardsRevealed {
            player: revealer,
            card_ids,
            ..
        } => {
            let mut ids = card_ids.clone();
            ids.sort();
            let mut hand = hand.to_vec();
            hand.sort();
            *revealer == player && ids == hand
        }
        _ => false,
    })
}

/// Discarding a Forest and a Lightning Bolt counts two cards — the land
/// included — so the caster chooses exactly two nonland cards, and P1 discards
/// exactly those two.
#[test]
fn last_rites_two_discards_choose_and_discard_two_nonland_cards() {
    let mut t = table(
        &["Forest", "Lightning Bolt", "Grizzly Bears"],
        &["Shock", "Counterspell", "Divination", "Forest"],
    );
    let (forest, bolt, bears) = (t.caster_hand[0], t.caster_hand[1], t.caster_hand[2]);
    let (shock, counterspell, divination, their_forest) = (
        t.target_hand[0],
        t.target_hand[1],
        t.target_hand[2],
        t.target_hand[3],
    );

    let events = t.cast_and_discard(&[forest, bolt]);
    assert!(t.in_graveyard(forest) && t.in_graveyard(bolt));
    assert!(
        reveals_hand(&events, P1, &t.target_hand),
        "P1 reveals their whole hand: {events:?}"
    );
    assert_reveal_choice(
        &t.runner,
        &[shock, counterspell, divination],
        ObjectSelectionCardinality::Exactly { count: 2 },
    );

    t.choose(&[shock, divination]);

    t.assert_spell_finished();
    assert!(t.in_graveyard(shock) && t.in_graveyard(divination));
    let mut kept = vec![counterspell, their_forest];
    kept.sort();
    assert_eq!(t.hand(P1), kept, "P1 discards only the two chosen cards");
    assert_eq!(
        t.hand(P0),
        vec![bears],
        "the caster keeps the undiscarded card"
    );
}

/// CR 107.1c: discarding zero cards is legal, so zero cards are chosen. P1
/// still reveals their hand, nothing is discarded, and the spell finishes.
#[test]
fn last_rites_zero_discards_reveal_and_discard_nothing() {
    let mut t = table(
        &["Forest", "Lightning Bolt"],
        &["Shock", "Counterspell", "Divination"],
    );

    let events = t.cast_and_discard(&[]);
    assert!(
        reveals_hand(&events, P1, &t.target_hand),
        "P1 still reveals their hand: {events:?}"
    );

    t.assert_spell_finished();
    let mut caster = t.caster_hand.clone();
    caster.sort();
    let mut target = t.target_hand.clone();
    target.sort();
    assert_eq!(t.hand(P0), caster, "the caster discarded nothing");
    assert_eq!(
        t.hand(P1),
        target,
        "P1 discards nothing when none were chosen"
    );
}

/// CR 609.3: three discards against a hand with two nonland cards choose both
/// of them. Two is neither the printed count read uncapped (three) nor a fixed
/// single pick. P1 discards both and keeps the Forest.
#[test]
fn last_rites_short_hand_chooses_every_eligible_card() {
    let mut t = table(
        &["Forest", "Lightning Bolt", "Grizzly Bears"],
        &["Shock", "Counterspell", "Forest"],
    );
    let discards = t.caster_hand.clone();
    let (shock, counterspell, their_forest) =
        (t.target_hand[0], t.target_hand[1], t.target_hand[2]);

    t.cast_and_discard(&discards);
    assert_reveal_choice(
        &t.runner,
        &[shock, counterspell],
        ObjectSelectionCardinality::Exactly { count: 2 },
    );

    t.choose(&[shock, counterspell]);

    t.assert_spell_finished();
    assert!(t.in_graveyard(shock) && t.in_graveyard(counterspell));
    assert_eq!(
        t.hand(P1),
        vec![their_forest],
        "the Forest stays in P1's hand"
    );
}

/// CR 608.2d: three of nine nonland cards can be chosen in 84 ways, more than
/// the AI's bounded list holds. The player can still submit the last three.
#[test]
fn last_rites_offers_every_nonland_card_through_the_interaction() {
    let mut t = table(
        &["Forest", "Lightning Bolt", "Grizzly Bears"],
        &[
            "Shock",
            "Counterspell",
            "Divination",
            "Murder",
            "Cancel",
            "Fog",
            "Terror",
            "Duress",
            "Giant Growth",
            "Forest",
        ],
    );
    let discards = t.caster_hand.clone();
    t.cast_and_discard(&discards);
    assert_reveal_choice(
        &t.runner,
        &t.target_hand[..9],
        ObjectSelectionCardinality::Exactly { count: 3 },
    );
    let WaitingFor::RevealChoice { cards, .. } = &t.runner.state().waiting_for else {
        unreachable!("asserted above")
    };
    let offered = cards.clone();
    let chosen = &offered[6..];

    assert!(submit_cards(&mut t.runner, P0, (3, 3), &offered, chosen));

    t.assert_spell_finished();
    assert!(chosen.iter().all(|&id| t.in_graveyard(id)));
    let mut kept = t.target_hand.clone();
    kept.retain(|id| !chosen.contains(id));
    kept.sort();
    assert_eq!(t.hand(P1), kept, "P1 discards only the three chosen cards");
}
