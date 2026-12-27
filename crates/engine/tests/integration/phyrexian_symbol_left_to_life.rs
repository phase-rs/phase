//! A Phyrexian symbol can be paid with 2 life (CR 107.4f). As a last resort, auto-tap
//! leaves such symbols of a spell to life and taps for the rest of its cost.
//!
//! Before, auto-tap looked for mana for every such symbol first. Beside a source with
//! "{1}, {T}: Add one mana of any color." it spent mana on the activation cost to
//! make the symbol's color, came up short, and the spell was not offered: Phyrexian
//! Metamorph ({3}{U/P}) with Mana Crypt and Talon Gates of Madara, although three
//! colorless mana and 2 life pay for it.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{ShardChoice, ShardOptions, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaSourcePenalty;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use crate::support::shared_card_db;

use ShardChoice::{PayLife, PayMana};
use ShardOptions::{LifeOnly, ManaOrLife};

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    creature: ObjectId,
}

/// P0's main phase with `permanents` untapped and `spell` in hand; P1 has two
/// Grizzly Bears, so that a target is asked for before the payment.
fn board(spell: &str, permanents: &[&str], life: i32) -> Board {
    let bears = ["Grizzly Bears", "Grizzly Bears"];
    board_against(&bears, Zone::Hand, spell, permanents, life)
}

/// As [`board`], with these `creatures` for P1, `spell` in `zone`, and three Islands in P0's
/// graveyard.
fn board_against(
    creatures: &[&str],
    zone: Zone,
    spell: &str,
    permanents: &[&str],
    life: i32,
) -> Board {
    let db = shared_card_db().expect("the card fixture is committed");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, life);
    for name in permanents {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let creatures: Vec<_> = creatures
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db))
        .collect();
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Graveyard, db);
    }
    let spell = scenario.add_real_card(P0, spell, zone, db);
    let mut runner = scenario.build();
    // Some permanents enter tapped; here they have been there since an earlier turn.
    for (_, object) in runner.state_mut().objects.iter_mut() {
        object.tapped = false;
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    Board {
        runner,
        spell,
        creature: creatures[0],
    }
}

impl Board {
    fn offer(&self) -> Option<GameAction> {
        legal_actions(self.runner.state()).into_iter().find(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == self.spell),
        )
    }

    /// P0's life and mana, and the permanents that are tapped.
    fn resources(&self) -> (i32, usize, Vec<ObjectId>) {
        let state = self.runner.state();
        let tapped = state.battlefield.iter().copied();
        (
            self.runner.life(P0),
            state.players[0].mana_pool.total(),
            tapped.filter(|id| state.objects[id].tapped).collect(),
        )
    }

    /// The number of P0's cards with this name in `zone`.
    fn count(&self, zone: Zone, name: &str) -> usize {
        let objects = self.runner.state().objects.values();
        objects
            .filter(|card| card.owner == P0 && card.zone == zone && card.name == name)
            .count()
    }

    /// The mana spent to cast the spell.
    fn mana_spent(&self) -> u32 {
        self.runner.state().objects[&self.spell].mana_spent_to_cast_amount
    }

    /// Answers a prompt with an action that is offered there.
    fn answer(&mut self, answer: GameAction) {
        assert!(
            legal_actions(self.runner.state()).contains(&answer),
            "{answer:?} is offered at {:?}",
            self.runner.state().waiting_for
        );
        self.runner.act(answer).expect("the answer is legal");
    }

    /// Taps an untapped land with this name for mana.
    fn tap_for_mana(&mut self, name: &str) {
        let state = self.runner.state();
        let (.., grouped) = legal_actions_full(state);
        let tap = grouped.into_values().flatten().find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if state.objects[&selection.source.object_id].name == name)
        });
        let tap = tap.expect("the land can be tapped");
        self.runner.act(tap).expect("the tap is legal");
    }

    /// Casts the offered spell with automatic payment up to the prompt for its
    /// life-payable symbols, which must show `options` before anything is paid. Other
    /// costs take the last of the cards that P0 can choose.
    fn cast_to_prompt(&mut self, options: &[ShardOptions]) {
        let before = self.resources();
        let offer = self.offer().expect("the spell is offered");
        self.runner.act(offer).expect("the offer is legal");
        for _ in 0..3 {
            let answer = match &self.runner.state().waiting_for {
                WaitingFor::TargetSelection { player: P0, .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(self.creature)),
                },
                WaitingFor::PayCost {
                    player: P0,
                    choices,
                    count,
                    ..
                } => GameAction::SelectCards {
                    cards: choices[choices.len() - count..].to_vec(),
                },
                _ => break,
            };
            self.answer(answer);
        }
        let WaitingFor::PhyrexianPayment {
            player: P0, shards, ..
        } = &self.runner.state().waiting_for
        else {
            panic!("unexpected prompt: {:?}", self.runner.state().waiting_for);
        };
        let shown: Vec<_> = shards.iter().map(|shard| shard.options).collect();
        assert_eq!(shown, options);
        assert_eq!(self.resources(), before, "nothing is paid at the prompt");
    }

    /// Casts the offered spell, paying its life-payable symbols as `choices` says at a
    /// prompt that shows `options`. Returns the life paid.
    fn cast(&mut self, options: &[ShardOptions], choices: &[ShardChoice]) -> i32 {
        let before = self.runner.life(P0);
        self.cast_to_prompt(options);
        self.answer(GameAction::SubmitPhyrexianChoices {
            choices: choices.to_vec(),
        });
        // CR 601.2h: a cost that waits for the mana asks for its cards once the mana is made.
        if let WaitingFor::PayCost {
            player: P0,
            choices,
            count,
            ..
        } = &self.runner.state().waiting_for
        {
            let cards = choices[choices.len() - count..].to_vec();
            self.answer(GameAction::SelectCards { cards });
        }
        let state = self.runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{:?}",
            state.waiting_for
        );
        assert_eq!(
            state.objects[&self.spell].zone,
            Zone::Stack,
            "the spell is cast"
        );
        before - self.runner.life(P0)
    }

    /// The least life with which the offered cast can be completed, over every
    /// answer to every prompt; `None` when no answers complete it.
    fn least_life(&self) -> Option<i32> {
        let mut least = None;
        let offer = self.offer().expect("the spell is offered");
        let mut open = vec![(self.runner.state().clone(), offer)];
        while let Some((state, action)) = open.pop() {
            let mut runner = GameRunner::from_state(state);
            if runner.act(action).is_err() {
                continue;
            }
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                open.extend(
                    legal_actions(runner.state())
                        .into_iter()
                        .filter(|action| !matches!(action, GameAction::CancelCast))
                        .map(|action| (runner.state().clone(), action)),
                );
            } else if runner.state().objects[&self.spell].zone == Zone::Stack {
                let paid = self.runner.life(P0) - runner.life(P0);
                least = Some(least.map_or(paid, |least: i32| least.min(paid)));
            }
        }
        least
    }
}

#[test]
fn metamorph_is_cast_with_life_beside_a_filter_source() {
    // CR 107.4f + CR 601.2g: {3} from the colorless mana, 2 life for {U/P}.
    for permanents in [
        &["Mana Crypt", "Talon Gates of Madara"][..],
        &["Talon Gates of Madara", "Mana Crypt"],
        &["Sol Ring", "Unknown Shores"],
        // The same ability on an artifact.
        &["Mana Crypt", "Prismatic Lens"],
        // {2} for the color: Crypt and Wastes make exactly {3}.
        &["Mana Crypt", "Wastes", "Celestial Prism"],
        // No filter source: offered before as well.
        &["Mana Crypt", "Wastes"],
    ] {
        let mut board = board("Phyrexian Metamorph", permanents, 20);
        assert_eq!(board.cast(&[LifeOnly], &[PayLife]), 2, "{permanents:?}");
    }
}

#[test]
fn canceling_at_the_prompt_takes_the_spell_back() {
    let sources = ["Mana Crypt", "Talon Gates of Madara"];
    let mut board = board("Phyrexian Metamorph", &sources, 20);
    let before = board.resources();
    board.cast_to_prompt(&[LifeOnly]);
    board.answer(GameAction::CancelCast);
    let state = board.runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.objects[&board.spell].zone, Zone::Hand);
    assert!(state.stack.is_empty());
    assert_eq!(board.resources(), before);
    // It can be cast again.
    assert_eq!(board.cast(&[LifeOnly], &[PayLife]), 2);
}

#[test]
fn dismember_leaves_one_or_both_symbols_to_life() {
    // {1}{B/P}{B/P}: Prismatic Lens alone pays {1}. At 3 life only one {B/P} can be
    // paid with life, and the Swamp pays the other. The engine takes that mix only with the
    // life first, as before.
    let (either, mixed) = ([ManaOrLife, ManaOrLife], [PayLife, PayMana]);
    for (permanents, life, options, choices, paid) in [
        (
            &["Prismatic Lens"][..],
            20,
            [LifeOnly, LifeOnly],
            [PayLife, PayLife],
            4,
        ),
        (&["Prismatic Lens", "Swamp"], 3, either, mixed, 2),
        (&["Unknown Shores", "Swamp"], 3, either, mixed, 2),
    ] {
        let mut board = board("Dismember", permanents, life);
        assert_eq!(board.cast(&options, &choices), paid, "{permanents:?}");
    }
}

#[test]
fn a_symbol_the_sources_can_pay_costs_no_life() {
    // Mana Crypt and Sol Ring make four: one through the Gates for {U}, three for {3}.
    let mut metamorph = board(
        "Phyrexian Metamorph",
        &["Mana Crypt", "Sol Ring", "Talon Gates of Madara"],
        20,
    );
    assert_eq!(metamorph.cast(&[ManaOrLife], &[PayMana]), 0);
    // Apostle's Blessing is {1}{W/P}: {1} from the Birds, {W} from the Plains.
    let blessing = board("Apostle's Blessing", &["Birds of Paradise", "Plains"], 20);
    assert_eq!(blessing.least_life(), Some(0));
}

#[test]
fn life_that_cannot_be_paid_does_not_make_the_spell_payable() {
    // {1}{B/P}{B/P}: Prismatic Lens pays {1}, and two life payments need 4 life (CR 119.4).
    assert!(board("Dismember", &["Prismatic Lens"], 3).offer().is_none());
    assert!(board("Dismember", &["Prismatic Lens"], 4).offer().is_some());
    // Yasharn, Implacable Earth: "Players can't pay life or sacrifice nonland
    // permanents to cast spells or activate abilities."
    let with_yasharn = ["Prismatic Lens", "Yasharn, Implacable Earth"];
    assert!(board("Dismember", &with_yasharn, 20).offer().is_none());
    // Two mana are not three, whatever life pays.
    assert!(board("Phyrexian Metamorph", &["Mana Crypt"], 20)
        .offer()
        .is_none());
}

#[test]
fn life_the_source_costs_does_not_pay_for_symbols() {
    // Act of Aggression is {3}{R/P}{R/P}. Ancient Tomb deals 2 damage: at 5 life, 3 are
    // left, enough for one symbol, and the sources have no mana for the other.
    let sources = ["Ancient Tomb", "Prismatic Lens"];
    assert!(board("Act of Aggression", &sources, 5).offer().is_none());
    let board = board("Act of Aggression", &sources, 7);
    assert_eq!(board.least_life(), Some(6));
}

#[test]
fn a_source_to_sacrifice_costs_no_more_life_than_before() {
    // The player chooses what to sacrifice, so auto-tap may not settle for life first.
    // Each source makes mana equal to the mana value of what it sacrifices: Soldevi Adnate
    // can sacrifice itself, Priest of Yawgmoth the Lens, and Red Priest of Yawgmoth itself.
    for (permanents, life) in [
        (["Soldevi Adnate", "Talon Gates of Madara"], 0),
        (["Priest of Yawgmoth", "Prismatic Lens"], 0),
        (["Red Priest of Yawgmoth", "Shimmering Grotto"], 2),
    ] {
        let board = board("Dismember", &permanents, 20);
        assert_eq!(board.least_life(), Some(life), "{permanents:?}");
    }
}

#[test]
fn the_player_chooses_what_to_sacrifice() {
    // Phyrexian Tower: "{T}: Add {C}." and "{T}, Sacrifice a creature: Add {B}{B}." The
    // sacrifice and the Wastes pay {3}. If auto-tap took {C} from the Tower, the Wastes and the
    // Lens would do for the rest, but the player couldn't choose the sacrifice any more.
    let tower = "Phyrexian Tower";
    let permanents = ["Prismatic Lens", "Wastes", tower, "Memnite", "Ornithopter"];
    let mut board = board("Phyrexian Metamorph", &permanents, 20);
    let offer = board.offer().expect("the spell is offered");
    board.runner.act(offer).expect("the offer is legal");
    let WaitingFor::ManaSourceSelection { options, .. } = &board.runner.state().waiting_for else {
        panic!("unexpected prompt: {:?}", board.runner.state().waiting_for);
    };
    let state = board.runner.state();
    let sacrifice = options
        .iter()
        .find(|row| row.penalty == ManaSourcePenalty::Sacrifices)
        .expect("a sacrifice is offered")
        .clone();
    assert_eq!(state.objects[&sacrifice.source.object_id].name, tower);
    assert!(!state.objects[&sacrifice.source.object_id].tapped);
    let selection = GameAction::ActivateManaSource {
        selection: sacrifice,
    };
    board.runner.act(selection).expect("the option is legal");
    let WaitingFor::PayCost { choices, .. } = &board.runner.state().waiting_for else {
        panic!("unexpected prompt: {:?}", board.runner.state().waiting_for);
    };
    let creatures = choices.clone();
    assert_eq!(creatures.len(), 2);
    assert_eq!(board.count(Zone::Battlefield, "Memnite"), 1);
    assert_eq!(board.count(Zone::Battlefield, "Ornithopter"), 1);
    let state = board.runner.state();
    let memnite = creatures
        .into_iter()
        .filter(|id| state.objects[id].name == "Memnite")
        .collect();
    board.answer(GameAction::SelectCards { cards: memnite });
    assert_eq!(board.count(Zone::Graveyard, "Memnite"), 1);
    assert_eq!(board.count(Zone::Battlefield, "Ornithopter"), 1);
    board.answer(GameAction::PassPriority);
    board.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife],
    });
    assert_eq!(board.count(Zone::Stack, "Phyrexian Metamorph"), 1);
    assert_eq!(board.mana_spent(), 3);
    assert_eq!(board.runner.life(P0), 18);
}

#[test]
fn an_offered_spell_can_be_completed() {
    // `None`: not offered, because no payment is found.
    for (spell, permanents, life, paid) in [
        // {3}{R/P}{R/P} at 3 life: one symbol must be paid with mana.
        (
            "Act of Aggression",
            &["Island", "Mountain", "Plains", "Prismatic Lens"][..],
            3,
            Some(2),
        ),
        // {1}{B/P}{B/P} at 3 life: only one symbol can be paid with life, and the Prism
        // needs two mana to make the other, but the Gates make only one.
        (
            "Dismember",
            &["Celestial Prism", "Talon Gates of Madara"],
            3,
            None,
        ),
        // Pristine Talisman: "{T}: Add {C}. You gain 1 life." 2 life are paid, 1 is gained.
        (
            "Phyrexian Metamorph",
            &["Pristine Talisman", "Prismatic Lens", "Wastes"],
            3,
            Some(1),
        ),
        // {2}{G}{G/U/P}{U} (CR 107.4f).
        (
            "Tamiyo, Compleated Sage",
            &["Forest", "Island", "Wastes", "Unknown Shores"],
            20,
            Some(2),
        ),
    ] {
        let board = board(spell, permanents, life);
        let completed = board
            .offer()
            .map(|_| board.least_life().expect("an offer can be completed"));
        assert_eq!(completed, paid, "{spell}: {permanents:?}");
    }
}

#[test]
fn what_the_last_resort_leaves_out_is_never_offered_in_vain() {
    // The rules allow these casts, but the engine doesn't find them. Should they be offered
    // one day, they must also be completed. The two Bears are two targets: a spell with only one
    // is tried with it before it is offered.
    let bears = ["Grizzly Bears", "Grizzly Bears"];
    for (zone, spell, permanents, life) in [
        // Each Pristine Talisman gains 1 life only when it is tapped: 1 + 2 - 2 leaves 1.
        (
            Zone::Hand,
            "Phyrexian Metamorph",
            &["Pristine Talisman", "Pristine Talisman", "Prismatic Lens"][..],
            1,
        ),
        // {4}{B}{B/P}: the Petal's sacrifice is the player's choice.
        (
            Zone::Hand,
            "Vraska, Betrayal's Sting",
            &[
                "Forest",
                "Lotus Petal",
                "Talon Gates of Madara",
                "Unknown Shores",
                "Unknown Shores",
            ],
            20,
        ),
        // Casts from the graveyard with another required cost. Escape: exile three cards.
        (
            Zone::Graveyard,
            "Phyrexian Metamorph",
            &["Underworld Breach", "Mana Crypt", "Talon Gates of Madara"],
            20,
        ),
        // Festival of Embers: "During your turn, you may cast instant and sorcery spells from
        // your graveyard by paying 1 life in addition to their other costs."
        (
            Zone::Graveyard,
            "Dismember",
            &["Festival of Embers", "Prismatic Lens"],
            20,
        ),
        // Maestros Ascendancy: "[...] by sacrificing a creature in addition to paying its
        // other costs."
        (
            Zone::Graveyard,
            "Dismember",
            &["Maestros Ascendancy", "Memnite", "Prismatic Lens"],
            20,
        ),
    ] {
        let board = board_against(&bears, zone, spell, permanents, life);
        assert!(
            board.offer().is_none() || board.least_life().is_some(),
            "{spell}: {permanents:?}"
        );
    }
}

#[test]
fn a_target_that_costs_life_is_not_refused() {
    // Terror of the Peaks: "Spells your opponents cast that target this creature cost an
    // additional 3 life to cast." The rules allow both casts, but the engine finds only the one
    // with Wastes. Should the other be offered one day, this target must be accepted too.
    for source in ["Wastes", "Prismatic Lens"] {
        let creatures = ["Terror of the Peaks", "Grizzly Bears"];
        let mut board = board_against(&creatures, Zone::Hand, "Dismember", &[source], 20);
        let offer = board.offer();
        assert!(offer.is_some() || source != "Wastes");
        if let Some(offer) = offer {
            board.runner.act(offer).expect("the offer is legal");
            board.answer(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(board.creature)),
            });
            // The 3 life are paid before the prompt for the symbols.
            board.answer(GameAction::SubmitPhyrexianChoices {
                choices: vec![PayLife, PayLife],
            });
            assert_eq!(board.count(Zone::Stack, "Dismember"), 1, "{source}");
            assert_eq!(board.runner.life(P0), 20 - 3 - 4, "{source}");
        }
    }
}

#[test]
fn life_for_an_ordinary_black_symbol_costs_no_loyalty() {
    // Vraska is {4}{B}{B/P}. K'rrik lets life pay for {B}, but compleated counts only the
    // {B/P} (CR 702.150a). The last resort isn't used under K'rrik, so there is no offer at
    // 3 life. The rules allow the cast; if it is offered one day, her loyalty must be right.
    let permanents = [
        "K'rrik, Son of Yawgmoth",
        "Wastes",
        "Wastes",
        "Wastes",
        "Swamp",
        "Prismatic Lens",
    ];
    let mut board = board("Vraska, Betrayal's Sting", &permanents, 3);
    if board.offer().is_some() {
        assert_eq!(
            board.cast(&[ManaOrLife, ManaOrLife], &[PayLife, PayMana]),
            2
        );
        board.runner.advance_until_stack_empty();
        let vraska = &board.runner.state().objects[&board.spell];
        assert_eq!(
            (vraska.zone, vraska.loyalty(Reader::Outside)),
            (Zone::Battlefield, Some(6))
        );
    }
}

#[test]
fn the_last_resort_does_not_undercut_trinisphere() {
    // "As long as this artifact is untapped, each spell that would cost less than three mana to
    // cast costs three mana to cast." Life for both symbols of Dismember leaves {1}, so three
    // mana are due (CR 601.2b, CR 601.2f), and the Lens makes one.
    let lens = board("Dismember", &["Trinisphere", "Prismatic Lens"], 20);
    assert!(lens.offer().is_none());
    // Life for the {U/P} of Phyrexian Metamorph leaves three mana.
    let sources = ["Trinisphere", "Mana Crypt", "Talon Gates of Madara"];
    let mut metamorph = board("Phyrexian Metamorph", &sources, 20);
    assert_eq!(metamorph.cast(&[LifeOnly], &[PayLife]), 2);
    assert_eq!(metamorph.mana_spent(), 3);
}

#[test]
fn an_escaped_spell_is_paid_as_before() {
    // Underworld Breach: "The escape cost is equal to the card's mana cost plus exile three
    // other cards from your graveyard." The cards are exiled only when the mana is paid, and
    // that payment makes mana for the whole cost, also when life pays {U/P}: Dimir Aqueduct is
    // tapped. For the {1} alone, auto-tap would sacrifice Lotus Petal, or tap Ancient Tomb,
    // whose 2 damage leave too little life.
    for (other, life) in [("Lotus Petal", 20), ("Ancient Tomb", 3)] {
        let permanents = [
            "Underworld Breach",
            "Wastes",
            "Wastes",
            "Dimir Aqueduct",
            other,
        ];
        let spell = "Phyrexian Metamorph";
        let bears = ["Grizzly Bears"];
        let mut board = board_against(&bears, Zone::Graveyard, spell, &permanents, life);
        for _ in 0..2 {
            board.tap_for_mana("Wastes");
        }
        let before = board.resources();
        board.cast_to_prompt(&[ManaOrLife]);
        assert_eq!(board.count(Zone::Graveyard, "Island"), 3);
        board.answer(GameAction::CancelCast);
        assert_eq!(board.count(Zone::Graveyard, "Island"), 3);
        assert_eq!(board.count(Zone::Graveyard, spell), 1);
        assert_eq!(board.resources(), before);

        assert_eq!(board.cast(&[ManaOrLife], &[PayLife]), 2, "{other}");
        assert_eq!(board.count(Zone::Exile, "Island"), 3);
        assert_eq!(board.mana_spent(), 3);
        assert_eq!(board.count(Zone::Battlefield, other), 1);
    }
}
