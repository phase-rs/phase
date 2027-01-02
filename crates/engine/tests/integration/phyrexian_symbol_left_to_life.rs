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
use engine::game::perf_counters::{cast_undo_record_snapshot, snapshot};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    CardPlayMode, CastingPermission, ChosenAttribute, Duration, ManaSpendPermission,
    PlayFromExileProvenance,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, ManaChoice};
use engine::types::game_state::{ShardChoice, ShardOptions, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaSourcePenalty, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::CastFrequency;
use engine::types::zones::{EtbTapState, Zone};
use engine::types::TargetRef;

use crate::support::shared_card_db;

use ShardChoice::{PayLife, PayMana};
use ShardOptions::{LifeOnly, ManaOnly, ManaOrLife};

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

    /// Taps an untapped land with this name for mana, for {B} if it makes that.
    fn tap_for_mana(&mut self, name: &str) {
        let state = self.runner.state();
        let (.., grouped) = legal_actions_full(state);
        let taps = grouped.into_values().flatten().filter_map(|action| {
            let GameAction::TapLandForMana { selection, .. } = &action else {
                return None;
            };
            let name_fits = state.objects[&selection.source.object_id].name == name;
            name_fits.then_some((selection.mana_type != ManaType::Black, action))
        });
        let tap = taps
            .min_by_key(|(not_black, _)| *not_black)
            .map(|(_, tap)| tap);
        let tap = tap.expect("the land can be tapped");
        self.runner.act(tap).expect("the tap is legal");
    }

    /// Activates the first mana ability that isn't a land's, for `mana`.
    fn make_mana_by_hand(&mut self, mana: ManaType) {
        let mut answer = |matches: &dyn Fn(&GameAction) -> bool| {
            let mut answers = legal_actions(self.runner.state()).into_iter();
            let answer = answers.find(|answer| matches(answer));
            self.answer(answer.expect("the answer is offered"));
        };
        answer(&|answer| matches!(answer, GameAction::ActivateAbility { .. }));
        let color = ManaChoice::SingleColor(mana);
        answer(
            &|answer| matches!(answer, GameAction::ChooseManaColor { choice, .. } if *choice == color),
        );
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
                WaitingFor::TargetSelection { player: P0, .. } => {
                    let targets = legal_actions(self.runner.state());
                    let creature = GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(self.creature)),
                    };
                    if targets.contains(&creature) {
                        creature
                    } else {
                        targets.into_iter().next().expect("the spell has a target")
                    }
                }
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

/// Casts the offered spell, announces `choices` at a prompt that shows `options`, and finishes
/// the payment. Returns the mana spent and the life lost.
fn cast_beside_trinisphere(
    board: &mut Board,
    options: &[ShardOptions],
    choices: &[ShardChoice],
) -> (u32, i32) {
    let life = board.cast(options, choices);
    (board.mana_spent(), life)
}

#[test]
fn trinisphere_counts_only_mana() {
    // The player announces life for a symbol first, then the total is determined, and it is
    // three mana at least (CR 601.2b, CR 601.2f).
    for (spell, symbols) in [("Dismember", 2), ("Gitaxian Probe", 1), ("Gut Shot", 1)] {
        let mut permanents = vec!["Trinisphere"];
        for _ in 0..3 {
            assert!(board(spell, &permanents, 20).offer().is_none(), "{spell}");
            permanents.push("Wastes");
        }
        let mut board = board(spell, &permanents, 20);
        let paid = cast_beside_trinisphere(
            &mut board,
            &vec![LifeOnly; symbols],
            &vec![PayLife; symbols],
        );
        assert_eq!(paid, (3, 2 * symbols as i32), "{spell}");
    }
}

#[test]
fn a_symbol_beside_trinisphere_can_be_paid_with_mana() {
    let sources = ["Trinisphere", "Island", "Wastes", "Wastes"];
    for (choice, life) in [(PayMana, 0), (PayLife, 2)] {
        let mut probe = board("Gitaxian Probe", &sources, 20);
        let paid = cast_beside_trinisphere(&mut probe, &[ManaOrLife], &[choice]);
        assert_eq!(paid, (3, life));
    }
    // At 1 life there is nothing to ask.
    let mut probe = board("Gitaxian Probe", &sources, 1);
    probe.runner.act(probe.offer().unwrap()).unwrap();
    let target = legal_actions(probe.runner.state()).swap_remove(0);
    probe.answer(target);
    assert_eq!(probe.mana_spent(), 3);
    // With one black source, one symbol of Dismember at least is paid with life. At 3 life, the
    // other one is not.
    let sources = ["Trinisphere", "Swamp", "Wastes", "Wastes"];
    for (life, options, choices) in [
        (3, [LifeOnly, ManaOnly], [PayLife, PayMana]),
        (20, [LifeOnly, ManaOrLife], [PayLife, PayMana]),
        (20, [LifeOnly, ManaOrLife], [PayLife, PayLife]),
    ] {
        let mut dismember = board("Dismember", &sources, life);
        let paid = cast_beside_trinisphere(&mut dismember, &options, &choices);
        let by_life = choices.iter().filter(|choice| matches!(choice, PayLife));
        assert_eq!(paid, (3, 2 * by_life.count() as i32));
    }
    // An announcement that the Swamp can't pay for is refused.
    let mut dismember = board("Dismember", &sources, 20);
    dismember.cast_to_prompt(&[LifeOnly, ManaOrLife]);
    let only_mana = GameAction::SubmitPhyrexianChoices {
        choices: vec![PayMana, PayMana],
    };
    assert!(dismember.runner.act(only_mana).is_err());
    let sources = ["Trinisphere", "Wastes", "Wastes", "Wastes"];
    assert!(board("Dismember", &sources, 3).offer().is_none());
    // A total that is higher anyway: Sphere of Resistance makes it {2}{B/P}{B/P}.
    let sources = ["Trinisphere", "Sphere of Resistance", "Wastes", "Wastes"];
    assert!(board("Dismember", &sources, 20).offer().is_none());
    let sources = [&sources[..], &["Swamp"]].concat();
    let mut dismember = board("Dismember", &sources, 20);
    let paid =
        cast_beside_trinisphere(&mut dismember, &[LifeOnly, ManaOrLife], &[PayLife, PayMana]);
    assert_eq!(paid, (3, 2));
}

#[test]
fn a_source_that_is_sacrificed_beside_trinisphere_is_the_players_choice() {
    let sources = ["Trinisphere", "Lotus Petal", "Wastes", "Wastes"];
    let mut probe = board("Gitaxian Probe", &sources, 20);
    probe.cast_to_prompt(&[ManaOrLife]);
    probe.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife],
    });
    assert!(matches!(
        probe.runner.state().waiting_for,
        WaitingFor::ManaSourceSelection { player: P0, .. }
    ));
    assert_eq!(probe.count(Zone::Battlefield, "Lotus Petal"), 1);
    assert_eq!(probe.runner.life(P0), 20);
}

#[test]
fn the_announced_life_is_paid_after_the_mana_abilities() {
    // CR 601.2g: "Mana abilities must be activated before costs are paid."
    // Pristine Talisman: "{T}: Add {C}. You gain 1 life." Phial of Galadriel: "If you would gain
    // life while you have 5 or less life, you gain twice that much life instead." At 6 life the
    // Talisman makes it 7, and Gut Shot's 2 life leave 5.
    let sources = [
        "Trinisphere",
        "Pristine Talisman",
        "Phial of Galadriel",
        "Wastes",
    ];
    let mut shot = board("Gut Shot", &sources, 6);
    assert_eq!(shot.cast(&[ManaOrLife], &[PayLife]), 1);
    assert_eq!((shot.mana_spent(), shot.runner.life(P0)), (3, 5));
}

/// Taps the Forest and Selvala, Heart of the Wilds ("{G}, {T}: Add X mana in any combination of
/// colors, where X is the greatest power among creatures you control.") by hand, in the order the
/// player would. Returns the mana in the pool.
fn tap_forest_and_selvala(board: &mut Board) -> usize {
    board.tap_for_mana("Forest");
    assert_eq!(board.resources().1, 1);
    let (.., grouped) = legal_actions_full(board.runner.state());
    let mut abilities = grouped.into_values().flatten();
    let selvala = abilities.find(|action| matches!(action, GameAction::ActivateAbility { .. }));
    let selvala = selvala.expect("Selvala can be activated");
    board.runner.act(selvala).expect("the activation is legal");
    let color = legal_actions(board.runner.state()).swap_remove(0);
    assert!(matches!(color, GameAction::ChooseManaColor { .. }));
    board.answer(color);
    board.resources().1
}

#[test]
fn announced_life_does_not_change_the_mana_made_before_it_is_paid() {
    // CR 601.2g-h. Death's Shadow (13/13): "This creature gets -X/-X, where X is your life
    // total." Selvala makes three mana at 10 life and two at 12, whether or not life for both
    // symbols of Dismember is announced. That life would make the Shadow larger too late.
    let sources = [
        "Trinisphere",
        "Death's Shadow",
        "Selvala, Heart of the Wilds",
        "Forest",
    ];
    for (life, mana) in [(10, 3), (12, 2)] {
        let mut before = board("Dismember", &sources, life);
        assert_eq!(tap_forest_and_selvala(&mut before), mana, "at {life} life");
    }
    assert!(board("Dismember", &sources, 12).offer().is_none());
    let mut dismember = board("Dismember", &sources, 10);
    let mut offer = dismember.offer().expect("the spell is offered");
    if let GameAction::CastSpell { payment_mode, .. } = &mut offer {
        *payment_mode = CastPaymentMode::Manual;
    }
    dismember.runner.act(offer).expect("the offer is legal");
    let target = Some(TargetRef::Object(dismember.creature));
    dismember.answer(GameAction::ChooseTarget { target });
    dismember.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife, PayLife],
    });
    assert_eq!(tap_forest_and_selvala(&mut dismember), 3);
    assert_eq!(dismember.runner.life(P0), 10, "no life is paid yet");
    dismember.answer(GameAction::PassPriority);
    assert_eq!((dismember.mana_spent(), dismember.runner.life(P0)), (3, 6));
}

#[test]
fn a_spell_is_offered_for_the_mana_made_before_the_announced_life_is_paid() {
    // Bighorner Rancher (2/5): "{T}: Add an amount of {G} equal to the greatest power among
    // creatures you control."
    let dismember = |creature: &str, life: i32| {
        board_with(&["Trinisphere", creature], |scenario| {
            let text = "{T}: Add an amount of {G} equal to the greatest power among creatures you \
                        control.";
            scenario.with_life(P0, life);
            scenario.add_creature_from_oracle(P0, "Bighorner Rancher", 2, 5, text);
            let db = shared_card_db().expect("the card fixture is committed");
            scenario.add_real_card(P0, "Dismember", Zone::Hand, db)
        })
    };
    // Death's Shadow is 3/3 at 10 life. At 12 life it is 1/1, and 5/5 only once 4 life is paid.
    assert_eq!(dismember("Death's Shadow", 10).least_life(), Some(4));
    assert!(dismember("Death's Shadow", 12).offer().is_none());
    // "Serra Avatar's power and toughness are each equal to your life total." It is 5/5 at 5
    // life, and 1/1 only once 4 life is paid.
    assert_eq!(dismember("Serra Avatar", 5).least_life(), Some(4));
}

/// P0 with Trinisphere, Sanctum of the Sun, `lands` and `spell` in hand; P1 has `creature`.
fn board_with_sanctum(spell: &str, life: i32, creature: &str, lands: &[&str]) -> Board {
    let mut target = None;
    let mut board = board_with(&[&["Trinisphere"], lands].concat(), |scenario| {
        let text = "{T}: Add X mana of any one color, where X is your life total.";
        scenario.with_life(P0, life);
        scenario.add_land_from_oracle(P0, "Sanctum of the Sun", text);
        let db = shared_card_db().expect("the card fixture is committed");
        target = Some(scenario.add_real_card(P1, creature, Zone::Battlefield, db));
        scenario.add_real_card(P0, spell, Zone::Hand, db)
    });
    board.creature = target.expect("the creature is on the battlefield");
    board
}

#[test]
fn mana_for_the_life_total_is_counted_before_the_announced_life_is_paid() {
    // CR 601.2g-h: Sanctum of the Sun makes three mana or more, and then the life is paid.
    for (spell, life, symbols) in [("Gut Shot", 3, 1), ("Gut Shot", 4, 1), ("Dismember", 5, 2)] {
        let mut board = board_with_sanctum(spell, life, "Grizzly Bears", &[]);
        let (options, choices) = (vec![ManaOrLife; symbols], vec![PayLife; symbols]);
        let paid = cast_beside_trinisphere(&mut board, &options, &choices);
        assert_eq!(paid, (3, 2 * symbols as i32), "{spell} at {life} life");
    }
}

#[test]
fn mana_for_the_life_total_is_counted_before_a_tax_is_paid() {
    // Terror of the Peaks: "Spells your opponents cast that target this creature cost an
    // additional 3 life to cast." At 6 life, the Sanctum makes six mana first. Then there is life
    // for that and for one symbol.
    let mut dismember = board_with_sanctum("Dismember", 6, "Terror of the Peaks", &[]);
    let paid =
        cast_beside_trinisphere(&mut dismember, &[ManaOrLife, ManaOnly], &[PayLife, PayMana]);
    assert_eq!(paid, (3, 5));
    // At 5 life, black mana from the Sanctum and the 3 life of the tax pay for it.
    let dismember = board_with_sanctum("Dismember", 5, "Terror of the Peaks", &[]);
    assert_eq!(dismember.least_life(), Some(3));
    // Tapped, it makes none. Two Forests and 2 life would pay {2}{R/P}, but not three mana.
    let forests = ["Forest", "Forest"];
    let mut shot = board_with_sanctum("Gut Shot", 20, "Grizzly Bears", &forests);
    assert!(shot.offer().is_some());
    for (_, object) in shot.runner.state_mut().objects.iter_mut() {
        object.tapped |= object.name == "Sanctum of the Sun";
    }
    assert!(shot.offer().is_none());
}

#[test]
fn a_creature_is_not_offered_where_mana_for_the_life_total_is_too_little() {
    // Vault Skirge ({1}{B/P}) costs three mana, and at 2 life Sanctum of the Sun makes two.
    for (life, is_offered) in [(2, false), (3, true)] {
        let skirge = board_with(&["Trinisphere"], |scenario| {
            let text = "{T}: Add X mana of any one color, where X is your life total.";
            scenario.with_life(P0, life);
            scenario.add_land_from_oracle(P0, "Sanctum of the Sun", text);
            let mut skirge = scenario.add_creature_to_hand(P0, "Vault Skirge", 1, 1);
            skirge.with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianBlack],
                generic: 1,
            });
            skirge.id()
        });
        assert_eq!(skirge.offer().is_some(), is_offered, "at {life} life");
    }
}

#[test]
fn a_source_that_deals_damage_does_not_take_the_announced_life() {
    // Ancient Tomb deals 2 damage, and life for both symbols is 4.
    let sources = ["Trinisphere", "Ancient Tomb", "Wastes"];
    assert!(board("Dismember", &sources, 5).offer().is_none());
    let (options, choices) = ([LifeOnly, LifeOnly], [PayLife, PayLife]);
    let mut dismember = board("Dismember", &sources, 7);
    let paid = cast_beside_trinisphere(&mut dismember, &options, &choices);
    assert_eq!(paid, (3, 6));
    // With three other lands, the player chooses the lands where auto-tap would take the
    // announced life (at 5 life) or the last life (at 6).
    let sources = ["Trinisphere", "Ancient Tomb", "Forest", "Forest", "Forest"];
    for life in [5, 6] {
        let mut dismember = board("Dismember", &sources, life);
        let before = dismember.resources();
        for canceled in [true, false] {
            dismember.cast_to_prompt(&options);
            dismember.answer(GameAction::SubmitPhyrexianChoices {
                choices: choices.to_vec(),
            });
            assert_eq!(dismember.runner.life(P0), life);
            if canceled {
                dismember.answer(GameAction::CancelCast);
                assert_eq!(dismember.resources(), before);
            }
        }
        for _ in 0..3 {
            dismember.tap_for_mana("Forest");
        }
        dismember.answer(GameAction::PassPriority);
        assert_eq!(dismember.mana_spent(), 3);
        assert_eq!(dismember.runner.life(P0), life - 4);
    }
    // The same where Lotus Petal has to be sacrificed for the {B}: 2 life are left.
    let sources = [
        "Trinisphere",
        "Ancient Tomb",
        "Forest",
        "Forest",
        "Lotus Petal",
    ];
    let mut dismember = board("Dismember", &sources, 4);
    dismember.cast_to_prompt(&[LifeOnly, ManaOrLife]);
    dismember.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife, PayMana],
    });
    dismember.tap_for_mana("Forest");
    dismember.tap_for_mana("Forest");
    dismember.make_mana_by_hand(ManaType::Black);
    dismember.answer(GameAction::PassPriority);
    assert_eq!((dismember.mana_spent(), dismember.runner.life(P0)), (3, 2));
}

#[test]
fn a_source_that_needs_mana_can_pay_beside_trinisphere() {
    // Prismatic Lens: "{1}, {T}: Add one mana of any color." At 3 life, one symbol of Dismember
    // has to be paid with mana, and only the Lens makes black.
    let sources = [
        "Trinisphere",
        "Prismatic Lens",
        "Island",
        "Island",
        "Wastes",
    ];
    let dismember = board("Dismember", &sources, 3);
    assert_eq!(dismember.least_life(), Some(2));
    assert!(board("Dismember", &sources[..3], 3).offer().is_none());
    // The same after the player is asked: the Lens makes red for Gut Shot's symbol.
    let sources = ["Trinisphere", "Prismatic Lens", "Forest", "Sol Ring"];
    assert_eq!(board("Gut Shot", &sources, 20).least_life(), Some(0));
    // Krark-Clan Ironworks: "Sacrifice an artifact: Add {C}{C}." Auto-tap doesn't use it.
    let sources = ["Trinisphere", "Krark-Clan Ironworks", "Dimir Aqueduct"];
    assert_eq!(board("Dismember", &sources, 3).least_life(), Some(2));
}

#[test]
fn the_player_taps_by_hand_where_auto_tap_wastes_mana() {
    // Celestial Prism: "{2}, {T}: Add one mana of any color." Auto-tap uses it for {2}{R} and
    // comes up short. Birds of Paradise, Forest and Prismatic Lens pay.
    let sources = [
        "Trinisphere",
        "Birds of Paradise",
        "Celestial Prism",
        "Forest",
        "Prismatic Lens",
    ];
    let mut shot = board("Gut Shot", &sources, 20);
    shot.cast_to_prompt(&[ManaOrLife]);
    shot.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayMana],
    });
    shot.make_mana_by_hand(ManaType::Red);
    shot.answer(GameAction::PassPriority);
    assert_eq!((shot.mana_spent(), shot.runner.life(P0)), (3, 20));
}

#[test]
fn mana_made_by_hand_pays_beside_trinisphere() {
    // The payment planner misses these payments: Ironworks sacrifices Memnite, one of that mana
    // pays for Prophetic Prism's blue, and Ironworks sacrifices the Prism.
    let (ironworks, altar) = ("Krark-Clan Ironworks", "Ashnod's Altar");
    let (memnite, shores) = ("Memnite", "Unknown Shores");
    for sources in [
        &["Trinisphere", ironworks, memnite, "Prophetic Prism"][..],
        &["Trinisphere", ironworks, memnite, shores],
        &["Trinisphere", altar, memnite, memnite, shores],
    ] {
        let probe = board("Gitaxian Probe", sources, 20);
        assert_eq!(probe.least_life(), Some(0), "{sources:?}");
    }
    // Terrarion: "{2}, {T}, Sacrifice this artifact: Add two mana in any combination of colors."
    let sources = ["Trinisphere", "Terrarion", "Wastes", "Wastes", "Wastes"];
    assert_eq!(board("Dismember", &sources, 3).least_life(), Some(0));
    assert!(board("Dismember", &sources[..3], 3).offer().is_none());
}

#[test]
fn a_spell_that_trinisphere_makes_unpayable_is_not_offered() {
    // Phyrexian Metamorph costs {1}{U/P} beside two Helms of Awakening, so two mana and 2 life
    // would pay without Trinisphere. Skirge Familiar ("Discard a card: Add {B}.") has no card
    // to discard once the only one is being cast.
    let helm = "Helm of Awakening";
    let sources = [helm, helm, "Skirge Familiar", "Wastes", "Wastes"];
    assert!(board("Phyrexian Metamorph", &sources, 20).offer().is_some());
    let sources = [&["Trinisphere"], &sources[..]].concat();
    assert!(board("Phyrexian Metamorph", &sources, 20).offer().is_none());
}

#[test]
fn mana_that_triggers_add_counts_beside_trinisphere() {
    // Mana Flare: "Whenever a player taps a land for mana, that player adds one mana of any type
    // that land produced." One Forest makes two mana, and Trinisphere asks for three.
    let sources = ["Trinisphere", "Mana Flare", "Forest", "Forest"];
    assert!(board("Gut Shot", &sources[..3], 20).offer().is_none());
    assert_eq!(board("Gut Shot", &sources, 20).least_life(), Some(2));
    // Skirk Prospector ("Sacrifice a Goblin: Add {R}.") makes the third mana, also while tapped.
    let sources = [&sources[..3], &["Skirk Prospector"]].concat();
    let mut shot = board("Gut Shot", &sources, 20);
    for (_, card) in shot.runner.state_mut().objects.iter_mut() {
        card.tapped = card.name == "Skirk Prospector";
    }
    assert!(shot.offer().is_some());
    // Caged Sun: "Whenever a land's ability causes you to add one or more mana of the chosen
    // color, add one additional mana of that color." Tropical Island makes {G}{G}, not {U}{U}.
    let beside_green_sun = |spell, lands: [&'static str; 2]| {
        let sources = [&["Trinisphere", "Caged Sun"], &lands[..]].concat();
        let mut board = board(spell, &sources, 20);
        for (_, card) in board.runner.state_mut().objects.iter_mut() {
            if card.name == "Caged Sun" {
                let green = ChosenAttribute::Color(ManaColor::Green);
                card.chosen_attributes.push(green);
            }
        }
        board
    };
    let dismember = beside_green_sun("Dismember", ["Tropical Island", "Swamp"]);
    assert!(dismember.offer().is_some());
    // So does Mana Confluence, although no cost asks for {G}.
    let mut shot = beside_green_sun("Gut Shot", ["Mana Confluence", "Wastes"]);
    shot.cast_to_prompt(&[LifeOnly]);
}

#[test]
fn mana_that_triggers_add_pays_only_for_symbols_of_its_color() {
    // With Mana Flare, each land makes two mana of its type. Mox Jet ("{T}: Add {B}.") makes one.
    for (spell, sources, options) in [
        ("Gut Shot", &["Forest", "Forest"][..], &[LifeOnly][..]),
        ("Gut Shot", &["Mountain", "Mountain"], &[ManaOrLife]),
        ("Gut Shot", &["Forest", "Mountain"], &[ManaOrLife]),
        ("Dismember", &["Forest", "Forest"], &[LifeOnly, LifeOnly]),
        (
            "Dismember",
            &["Forest", "Forest", "Mox Jet"],
            &[LifeOnly, ManaOrLife],
        ),
        ("Dismember", &["Forest", "Swamp"], &[ManaOrLife, ManaOrLife]),
    ] {
        let sources = [&["Trinisphere", "Mana Flare"], sources].concat();
        let mut by_mana = board(spell, &sources, 20);
        by_mana.cast_to_prompt(options);
        let only_mana = GameAction::SubmitPhyrexianChoices {
            choices: vec![PayMana; options.len()],
        };
        let accepted = by_mana.runner.act(only_mana).is_ok();
        assert_eq!(
            accepted,
            !options.contains(&LifeOnly),
            "{spell} {sources:?}"
        );
        // As much mana as the prompt allows, and then none.
        let most_mana: Vec<_> = options
            .iter()
            .map(|option| match option {
                LifeOnly => PayLife,
                ManaOnly | ManaOrLife => PayMana,
            })
            .collect();
        for choices in [most_mana, vec![PayLife; options.len()]] {
            let by_life = choices.iter().filter(|choice| matches!(choice, PayLife));
            let paid = (3, 2 * by_life.count() as i32);
            let mut board = board(spell, &sources, 20);
            assert_eq!(
                cast_beside_trinisphere(&mut board, options, &choices),
                paid,
                "{spell} {sources:?}"
            );
        }
    }
}

#[test]
fn sources_pay_only_for_symbols_of_a_color_they_make() {
    // How much mana these make depends on the order or on a choice, but none of it is {R} or {B}.
    // Crystal Vein: "{T}: Add {C}." and "{T}, Sacrifice this land: Add {C}{C}." Cabal Coffers:
    // "{2}, {T}: Add {B} for each Swamp you control."
    let forests = ["Forest", "Forest"];
    for (spell, others, options, damage) in [
        ("Gut Shot", &["Crystal Vein"][..], &[LifeOnly][..], 0),
        ("Dismember", &["Crystal Vein"], &[LifeOnly, LifeOnly], 0),
        ("Gut Shot", &["Cabal Coffers", "Forest"], &[LifeOnly], 0),
        ("Gut Shot", &["Havenwood Battleground"], &[LifeOnly], 0),
        // Ancient Tomb: "{T}: Add {C}{C}. This land deals 2 damage to you."
        ("Dismember", &["Ancient Tomb"], &[LifeOnly, LifeOnly], 2),
        ("Gut Shot", &["Mana Flare", "Ancient Tomb"], &[LifeOnly], 2),
    ] {
        let sources = [&["Trinisphere"], &forests[..], others].concat();
        let mut by_mana = board(spell, &sources, 20);
        by_mana.cast_to_prompt(options);
        let only_mana = GameAction::SubmitPhyrexianChoices {
            choices: vec![PayMana; options.len()],
        };
        assert!(by_mana.runner.act(only_mana).is_err(), "{spell} {others:?}");
        let mut board = board(spell, &sources, 20);
        let choices = vec![PayLife; options.len()];
        let life = damage + 2 * choices.len() as i32;
        assert_eq!(
            cast_beside_trinisphere(&mut board, options, &choices),
            (3, life),
            "{spell} {others:?}"
        );
    }
    // Skirk Prospector ("Sacrifice a Goblin: Add {R}.") can make the color, and so can
    // Jack-o'-Lantern ("{1}, Exile this card from your graveyard: Add one mana of any color.")
    // after Krark-Clan Ironworks sacrificed it. The mana stays a choice.
    for others in [
        ["Crystal Vein", "Skirk Prospector"],
        ["Mana Flare", "Skirk Prospector"],
        ["Krark-Clan Ironworks", "Jack-o'-Lantern"],
    ] {
        let sources = [&["Trinisphere"], &forests[..], &others].concat();
        board("Gut Shot", &sources, 20).cast_to_prompt(&[ManaOrLife]);
    }
}

#[test]
fn mana_is_offered_only_where_its_own_cost_can_be_paid() {
    // Two green mana are in the pool, and Prismatic Lens is untapped: "{T}: Add {C}." and "{1},
    // {T}: Add one mana of any color." With {R} from the Lens, only two mana are left.
    let sources = ["Trinisphere", "Prismatic Lens", "Forest", "Forest"];
    let green_mana = || {
        let mut shot = board("Gut Shot", &sources, 20);
        shot.tap_for_mana("Forest");
        shot.tap_for_mana("Forest");
        shot
    };
    let mut by_mana = green_mana();
    by_mana.cast_to_prompt(&[LifeOnly]);
    let only_mana = GameAction::SubmitPhyrexianChoices {
        choices: vec![PayMana],
    };
    assert!(by_mana.runner.act(only_mana).is_err());
    let by_life = cast_beside_trinisphere(&mut green_mana(), &[LifeOnly], &[PayLife]);
    assert_eq!(by_life, (3, 2));
}

#[test]
fn life_is_offered_only_where_the_mana_leaves_it() {
    // Treasonous Ogre: "Pay 3 life: Add {R}." At 4 life, it makes the third mana for Gut Shot,
    // and 1 life is left. That is enough for the spell with {R}, but not for 2 life more.
    let sources = ["Trinisphere", "Treasonous Ogre", "Forest", "Forest"];
    let mut shot = board("Gut Shot", &sources, 4);
    assert_eq!(shot.least_life(), Some(3));
    let offer = shot.offer().expect("the spell is offered");
    shot.runner.act(offer).expect("the offer is legal");
    while let WaitingFor::TargetSelection { .. } = &shot.runner.state().waiting_for {
        shot.answer(legal_actions(shot.runner.state()).swap_remove(0));
    }
    // There is nothing to choose, so the player isn't asked.
    let state = shot.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        state.waiting_for
    );
    // At 5 life, either way is open.
    board("Gut Shot", &sources, 5).cast_to_prompt(&[ManaOrLife]);
}

/// Two lands and seven sources that only change mana ("{1}, {T}: Add one mana of any color."), too
/// many to try every order. They never make the three mana of a spell beside Trinisphere.
const TOO_MANY_ORDERS: [&str; 10] = [
    "Trinisphere",
    "Wastes",
    "Forest",
    "Chromatic Star",
    "Barbed Sextant",
    "Golden Egg",
    "Omni-Cheese Pizza",
    "Mana Cylix",
    "Prophetic Prism",
    "Celestial Prism",
];

#[test]
fn where_the_search_for_mana_ends_early_the_spell_stays_offered() {
    // With one source like that the search tries every order, and finds no payment.
    assert!(board("Dismember", &TOO_MANY_ORDERS[..4], 20)
        .offer()
        .is_none());
    // Blood Celebrant ("{B}, Pay 1 life: Add one mana of any color.") can do it again and again.
    let celebrant = ["Trinisphere", "Blood Celebrant", "Swamp", "Forest"];
    assert!(board("Gut Shot", &celebrant, 20).offer().is_none());
    // Where it ends at its limit, the engine offers the spell, as it would for the cost before the
    // announcement, and the player can take it back.
    let mut dismember = board("Dismember", &TOO_MANY_ORDERS, 20);
    let before = dismember.resources();
    dismember.cast_to_prompt(&[LifeOnly; 2]);
    dismember.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife; 2],
    });
    dismember.answer(GameAction::CancelCast);
    assert_eq!(dismember.resources(), before);
}

#[test]
fn where_the_search_for_mana_ends_early_mana_is_not_an_answer() {
    // No payment was found, so the prompt doesn't show mana for a symbol, and refuses it.
    let mut dismember = board("Dismember", &TOO_MANY_ORDERS, 20);
    dismember.cast_to_prompt(&[LifeOnly; 2]);
    for choices in [[PayMana; 2], [PayLife, PayMana], [PayMana, PayLife]] {
        let mut runner = GameRunner::from_state(dismember.runner.state().clone());
        let choices = choices.to_vec();
        let answer = GameAction::SubmitPhyrexianChoices { choices };
        assert!(!legal_actions(runner.state()).contains(&answer));
        assert!(runner.act(answer).is_err());
    }
}

/// Listing the legal actions of `runner`: how many copies of the game the search for mana makes,
/// and on how many boards all layers are computed.
fn work_of_listing(runner: &GameRunner) -> [u64; 2] {
    let before = snapshot();
    assert!(!legal_actions(runner.state()).is_empty());
    let after = snapshot();
    [
        after.state_clone_for_legality - before.state_clone_for_legality,
        after.layers_full_eval - before.layers_full_eval,
    ]
}

#[test]
fn copies_of_a_spell_share_one_limited_search_for_mana() {
    // Underworld Breach: "Each nonland card in your graveyard has escape. The escape cost is equal
    // to the card's mana cost plus exile three other cards from your graveyard."
    let with_breach = [&TOO_MANY_ORDERS[..], &["Underworld Breach"]].concat();
    let work = |sources: &[&str], zone: Zone, copies: usize| {
        let board = board_with(sources, |scenario| {
            let db = shared_card_db().expect("the card fixture is committed");
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
            for _ in 0..3 {
                scenario.add_real_card(P0, "Island", Zone::Graveyard, db);
            }
            let in_zone = || scenario.add_real_card(P0, "Dismember", zone, db);
            let dismembers = std::iter::repeat_with(in_zone).take(copies);
            dismembers.last().expect("a copy")
        });
        assert_eq!(board.offer().is_some(), sources.len() > 4);
        work_of_listing(&board.runner)
    };
    // Where every order is tried, and where the search ends at its 256 copies.
    for (sources, zone, limit) in [
        (&TOO_MANY_ORDERS[..4], Zone::Hand, 50),
        (&TOO_MANY_ORDERS, Zone::Hand, 256 + 10),
        (&with_breach, Zone::Graveyard, 2 * 256 + 20),
    ] {
        let (one, seven) = (work(sources, zone, 1), work(sources, zone, 7));
        assert!(one.iter().all(|count| *count <= limit), "{one:?}");
        assert!(seven.iter().all(|count| *count <= limit + 50), "{seven:?}");
    }
}

#[test]
fn targets_of_a_spell_share_one_limited_search_for_mana() {
    // Each target is tried up to the prompt for the symbols, which asks for the search.
    let work = |targets: usize| {
        let bears = vec!["Grizzly Bears"; targets];
        let sources = &TOO_MANY_ORDERS;
        let mut board = board_against(&bears, Zone::Hand, "Dismember", sources, 20);
        let offer = board.offer().expect("the spell is offered");
        board.runner.act(offer).expect("the offer is legal");
        let waiting_for = &board.runner.state().waiting_for;
        assert!(matches!(waiting_for, WaitingFor::TargetSelection { .. }));
        work_of_listing(&board.runner)
    };
    let (two, eight) = (work(2), work(8));
    assert!(two.iter().all(|count| *count <= 256 + 20), "{two:?}");
    assert!(eight.iter().all(|count| *count <= 256 + 60), "{eight:?}");
}

#[test]
fn an_answer_for_the_symbols_starts_at_most_one_more_limited_search_for_mana() {
    // The prompt is asked with one search, and an answer starts one more: whether auto-tap leaves a
    // payment that the player can complete.
    let mut dismember = board("Dismember", &TOO_MANY_ORDERS, 20);
    dismember.cast_to_prompt(&[LifeOnly; 2]);
    let recorded = || cast_undo_record_snapshot().values;
    let recorded_before = recorded();
    let listing = work_of_listing(&dismember.runner);
    let before = snapshot().state_clone_for_legality;
    let choices = vec![PayLife; 2];
    dismember
        .runner
        .act(GameAction::SubmitPhyrexianChoices { choices })
        .expect("the answer is legal");
    let answer = snapshot().state_clone_for_legality - before;
    let limit = 2 * 256 + 20;
    assert!(listing.iter().all(|count| *count <= limit), "{listing:?}");
    assert!(answer <= limit, "{answer}");
    // None of these copies is taken back, so none records how to.
    assert!(recorded() - recorded_before <= 20);
}

#[test]
fn two_copies_that_are_paid_in_different_ways_have_their_own_search_for_mana() {
    use ManaSpendPermission::AnyTypeOrColor;
    let here = |owner: PlayerId, zone: Zone| (owner, zone, None);
    for (spell, sources, life, [unpayable, payable]) in [
        // Thieving Varmint: "{T}, Pay 1 life: Add two mana of any one color. Spend this mana only
        // to cast spells you don't own." Skirge Familiar: "Discard a card: Add {B}."
        (
            "Dismember",
            &["Thieving Varmint", "Skirge Familiar"][..],
            20,
            [here(P0, Zone::Exile), here(P1, Zone::Exile)],
        ),
        // Mana of any type can be spent to cast the second copy.
        (
            "Dismember",
            &["Forest", "Forest", "Skirge Familiar"],
            1,
            [
                here(P0, Zone::Exile),
                (P0, Zone::Exile, Some(AnyTypeOrColor)),
            ],
        ),
        // Vizier of the Menagerie: "You can spend mana of any type to cast creature spells." Ashnod's
        // Altar needs both creatures, and then only the permission of the second copy is left.
        (
            "Cathedral Membrane",
            &["Vizier of the Menagerie", "Ashnod's Altar", "Memnite"],
            1,
            [
                here(P0, Zone::Exile),
                (P0, Zone::Exile, Some(AnyTypeOrColor)),
            ],
        ),
        // Hoarding Broodlord: "Spells you cast from exile have convoke." Future Sight: "You may
        // play lands and cast spells from the top of your library."
        (
            "Dismember",
            &["Hoarding Broodlord", "Future Sight", "Treasonous Ogre"],
            12,
            [here(P0, Zone::Library), here(P0, Zone::Exile)],
        ),
    ] {
        for cards in [[unpayable, payable], [payable, unpayable]] {
            let mut copies = Vec::new();
            let sources = [&["Trinisphere"], sources].concat();
            let mut board = board_with(&sources, |scenario| {
                let db = shared_card_db().expect("the card fixture is committed");
                scenario.with_life(P0, life);
                scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
                scenario.add_real_card(P0, "Island", Zone::Hand, db);
                let copy = |(owner, zone, _)| scenario.add_real_card(owner, spell, zone, db);
                copies.extend(cards.map(copy));
                copies[0]
            });
            for (_, object) in board.runner.state_mut().objects.iter_mut() {
                object.tapped |= object.name == "Hoarding Broodlord";
            }
            for ((_, zone, spend), copy) in cards.into_iter().zip(&copies) {
                let card = board.runner.state_mut().objects.get_mut(copy);
                if zone == Zone::Exile {
                    let permissions = &mut card.expect("the card is in exile").casting_permissions;
                    permissions.push(play_from_exile(spend));
                }
            }
            for (card, copy) in cards.into_iter().zip(copies) {
                board.spell = copy;
                assert_eq!(
                    board.offer().is_some(),
                    card == payable,
                    "{sources:?} {cards:?}"
                );
            }
        }
    }
}

/// P0 may cast the card from exile this turn.
fn play_from_exile(mana_spend_permission: Option<ManaSpendPermission>) -> CastingPermission {
    CastingPermission::PlayFromExile {
        graveyard_replacement: None,
        provenance: PlayFromExileProvenance::Impulse,
        mode: CardPlayMode::Play,
        duration: Duration::UntilEndOfTurn,
        granted_to: P0,
        frequency: CastFrequency::Unlimited,
        source_id: None,
        invalidation: None,
        source_name: None,
        exiled_by_ability_controller: None,
        mana_spend_permission,
        card_filter: None,
        single_use_group: None,
        single_use: false,
        cast_cost_modifier: None,
        alt_ability_cost: None,
        without_paying_mana_cost: false,
        land_enter_tapped: EtbTapState::Unspecified,
        play_window: None,
    }
}

#[test]
fn a_target_that_makes_the_spell_dearer_has_its_own_search_for_mana() {
    // At 1 life, Dismember costs {1}{B}{B}. Swamp and two sacrifices to Phyrexian Altar
    // ("Sacrifice a creature: Add one mana of any color.") make that, but not {1} more.
    let sources = [
        "Trinisphere",
        "Swamp",
        "Phyrexian Altar",
        "Memnite",
        "Ornithopter",
    ];
    let mut dismember = board_with(&sources, |scenario| {
        let text = "Creatures and enchantments you control have \"Spells your opponents cast that \
                    target this permanent cost {1} more to cast.\"";
        scenario.with_life(P0, 1);
        scenario.add_creature_from_oracle(P1, "Callaphe, Beloved of the Sea", 2, 3, text);
        let db = shared_card_db().expect("the card fixture is committed");
        scenario.add_real_card(P0, "Dismember", Zone::Hand, db)
    });
    let offer = dismember.offer().expect("the spell is offered");
    dismember.runner.act(offer).expect("the offer is legal");
    let state = dismember.runner.state();
    let mut targets: Vec<_> = legal_actions(state)
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(id)),
            } => Some(state.objects[&id].name.clone()),
            _ => None,
        })
        .collect();
    targets.sort_unstable();
    assert_eq!(targets, ["Memnite", "Ornithopter"]);
}

#[test]
fn auto_tap_does_not_spoil_a_payment_that_was_offered() {
    // For the {B} of Dismember, auto-tap spends the mana of Wastes on Prismatic Lens ("{1}, {T}:
    // Add one mana of any color."). Blood Pet ("Sacrifice this creature: Add {B}.") is then one
    // mana too few. So the player taps, and it is enough.
    let sources = ["Trinisphere", "Wastes", "Prismatic Lens", "Blood Pet"];
    let mut dismember = board("Dismember", &sources, 20);
    dismember.cast_to_prompt(&[LifeOnly, ManaOrLife]);
    dismember.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife, PayMana],
    });
    dismember.tap_for_mana("Wastes");
    for source in ["Prismatic Lens", "Blood Pet"] {
        let mut objects = dismember.runner.state().objects.values();
        let source = objects.find(|object| object.name == source);
        dismember.answer(GameAction::ActivateAbility {
            source_id: source.expect("the source is there").id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        });
    }
    dismember.answer(GameAction::PassPriority);
    assert_eq!((dismember.mana_spent(), dismember.runner.life(P0)), (3, 18));
}

#[test]
fn trinisphere_tapped_for_the_spell_still_counts() {
    // Urza, Lord High Artificer: "Tap an untapped artifact you control: Add {U}." Trinisphere
    // stops when it is tapped, but the total was determined before that (CR 601.2f).
    let sources = [
        "Trinisphere",
        "Urza, Lord High Artificer",
        "Forest",
        "Forest",
    ];
    assert!(board("Gitaxian Probe", &sources[..3], 20).offer().is_none());
    let mut probe = board("Gitaxian Probe", &sources, 20);
    probe.cast_to_prompt(&[ManaOrLife]);
    probe.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife],
    });
    let tap = legal_actions(probe.runner.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::ActivateAbility { .. }));
    probe.answer(tap.expect("Urza's ability can be activated"));
    if let WaitingFor::PayCost { choices, .. } = &probe.runner.state().waiting_for {
        let cards = choices.clone();
        probe.answer(GameAction::SelectCards { cards });
    }
    let state = probe.runner.state();
    let tapped = |name| state.objects.values().any(|o| o.name == name && o.tapped);
    assert!(tapped("Trinisphere"));
    probe.answer(GameAction::PassPriority);
    assert_eq!((probe.mana_spent(), probe.runner.life(P0)), (3, 18));
}

#[test]
fn trinisphere_does_not_count_for_an_ability() {
    // Birthing Pod: "{1}{G/P}, {T}, Sacrifice a creature: ..."
    let sources = ["Trinisphere", "Birthing Pod", "Memnite", "Wastes"];
    let mut runner = board("Dismember", &sources, 20).runner;
    let activation = legal_actions(runner.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::ActivateAbility { .. }));
    runner
        .act(activation.expect("Birthing Pod is offered"))
        .expect("the offer is legal");
    while !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        let answers = legal_actions(runner.state()).into_iter();
        let mut answers = answers.filter(|answer| !matches!(answer, GameAction::CancelCast));
        let answer = answers.next().expect("the activation can be completed");
        runner.act(answer).expect("the answer is legal");
    }
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.life(P0), 18);
}

/// Activates the only ability of `card` in `zone` beside `permanents` at 20 life, and answers the
/// prompt for its Phyrexian symbol. The life that is left, and the permanents that are tapped.
fn activate_from(
    zone: Zone,
    card: &str,
    permanents: &[&str],
    answer: ShardChoice,
) -> (i32, Vec<String>) {
    let mut board = board_against(&["Grizzly Bears"; 2], zone, card, permanents, 20);
    let activation = legal_actions(board.runner.state()).into_iter().find(
        |action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == board.spell),
    );
    let activation = activation.unwrap_or_else(|| panic!("{card} is offered with {permanents:?}"));
    board.runner.act(activation).expect("the offer is legal");
    while !matches!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ) {
        if let WaitingFor::PhyrexianPayment { .. } = board.runner.state().waiting_for {
            let choices = vec![answer];
            board.answer(GameAction::SubmitPhyrexianChoices { choices });
            continue;
        }
        // Scavenge has a target. Any creature will do.
        let mut answers = legal_actions(board.runner.state());
        answers.retain(|answer| !matches!(answer, GameAction::CancelCast));
        board.answer(answers.swap_remove(0));
    }
    assert_eq!(board.count(Zone::Exile, card), 1);
    let (life, floating, tapped) = board.resources();
    assert_eq!(floating, 0);
    let objects = &board.runner.state().objects;
    let tapped = tapped.iter().map(|id| objects[id].name.clone()).collect();
    (life, tapped)
}

#[test]
fn trinisphere_does_not_count_for_plotting() {
    // Fblthp, Lost on the Range: "The top card of your library has plot. The plot cost is equal to
    // its mana cost." Plotting Gut Shot ({R/P}) is a special action (CR 116.2k).
    let fblthp = ["Trinisphere", "Fblthp, Lost on the Range"];
    let with_mountain = [fblthp[0], fblthp[1], "Mountain"];
    let plot =
        |permanents: &[&str], answer| activate_from(Zone::Library, "Gut Shot", permanents, answer);
    assert_eq!(plot(&with_mountain, PayMana), (20, vec!["Mountain".into()]));
    assert_eq!(plot(&with_mountain, PayLife), (18, vec![]));
    assert_eq!(plot(&fblthp, PayLife), (18, vec![]));
    // A spell still costs three mana there.
    let mut sources = with_mountain.to_vec();
    assert!(board("Gut Shot", &sources, 20).offer().is_none());
    sources.extend(["Mountain"; 2]);
    let mut gut_shot = board("Gut Shot", &sources, 20);
    assert_eq!(gut_shot.cast(&[ManaOrLife], &[PayLife]), 2);
    assert_eq!(gut_shot.mana_spent(), 3);
}

#[test]
fn trinisphere_does_not_count_for_an_ability_from_the_graveyard() {
    // Varolz, the Scar-Striped: "Each creature card in your graveyard has scavenge. The scavenge
    // cost is equal to its mana cost." Cathedral Membrane costs {1}{W/P}.
    let varolz = [
        "Trinisphere",
        "Varolz, the Scar-Striped",
        "Plains",
        "Plains",
    ];
    let scavenge = |permanents: &[&str], answer| {
        activate_from(Zone::Graveyard, "Cathedral Membrane", permanents, answer)
    };
    let plains = vec!["Plains".to_owned(); 2];
    assert_eq!(scavenge(&varolz, PayMana), (20, plains));
    assert_eq!(scavenge(&varolz[..3], PayLife), (18, vec!["Plains".into()]));
}

/// P0's main phase with `permanents` and a spell in hand that `add_spell` makes, for cards that
/// aren't in the fixture.
fn board_with(permanents: &[&str], add_spell: impl FnOnce(&mut GameScenario) -> ObjectId) -> Board {
    let db = shared_card_db().expect("the card fixture is committed");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 20);
    for name in permanents {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let spell = add_spell(&mut scenario);
    Board {
        runner: scenario.build(),
        spell,
        creature: spell,
    }
}

#[test]
fn a_cost_reduction_that_costs_life_is_applied_once_beside_trinisphere() {
    // Defiler of Instinct: "As an additional cost to cast red permanent spells, you may pay
    // 2 life. Those spells cost {R} less to cast if you paid life this way." With three Helms of
    // Awakening, Moltensteel Dragon ({4}{R/P}{R/P}) costs {1}{R/P}, and Trinisphere adds {1}.
    let helm = "Helm of Awakening";
    let mut sources = vec!["Trinisphere", "Defiler of Instinct", helm, helm, helm];
    sources.extend(["Mountain"; 3]);
    let mut dragon = board_with(&sources, |scenario| {
        let mut dragon = scenario.add_creature_to_hand(P0, "Moltensteel Dragon", 4, 4);
        dragon.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianRed; 2],
            generic: 4,
        });
        dragon.as_artifact_creature().id()
    });
    dragon.runner.act(dragon.offer().unwrap()).unwrap();
    assert!(matches!(
        dragon.runner.state().waiting_for,
        WaitingFor::DefilerPayment { player: P0, .. }
    ));
    dragon.answer(GameAction::DecideOptionalCost { index: 0 });
    dragon.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayMana],
    });
    assert_eq!((dragon.mana_spent(), dragon.runner.life(P0)), (3, 18));
}

#[test]
fn a_spell_with_x_can_be_cast_beside_trinisphere() {
    // Corrosive Gale costs {X}{G/P}: X is chosen first, and 3 mana pay for X = 3.
    let text = "Corrosive Gale deals X damage to each creature with flying.";
    let sources = ["Trinisphere", "Wastes", "Wastes", "Wastes"];
    let gale = board_with(&sources, |scenario| {
        let mut gale = scenario.add_spell_to_hand_from_oracle(P0, "Corrosive Gale", false, text);
        gale.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::PhyrexianGreen],
            generic: 0,
        });
        gale.id()
    });
    assert_eq!(gale.least_life(), Some(2));
}

#[test]
fn compleated_counts_the_symbol_beside_trinisphere() {
    // Tamiyo, Compleated Sage costs {2}{G}{G/U/P}{U}, and {2} less here. "If life was paid, this
    // planeswalker enters with two fewer loyalty counters."
    let helm = "Helm of Awakening";
    let sources = ["Trinisphere", helm, helm, "Forest", "Island"];
    let mut tamiyo = board("Tamiyo, Compleated Sage", &sources, 20);
    // Two mana are enough here, although the minimum should make it three.
    assert_eq!(tamiyo.cast(&[LifeOnly], &[PayLife]), 2);
    let spell = &tamiyo.runner.state().objects[&tamiyo.spell];
    assert_eq!(spell.phyrexian_life_paid, 1);
}

#[test]
fn a_spell_with_casualty_costs_three_mana_beside_trinisphere() {
    // Silverquill, the Disputant: "Each instant and sorcery spell you cast has casualty 1."
    // The mana window is open once the creature is chosen, before the total is determined.
    let silverquill = "Silverquill, the Disputant";
    let sources = ["Trinisphere", silverquill, "Ancient Tomb", "Unknown Shores"];
    let mut probe = board("Gitaxian Probe", &sources, 20);
    probe.runner.act(probe.offer().unwrap()).unwrap();
    while !matches!(
        probe.runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ) {
        // The first answers pay for casualty with Silverquill and choose a target.
        let mut answers = legal_actions(probe.runner.state());
        answers.retain(|answer| !matches!(answer, GameAction::CancelCast));
        probe.answer(answers.swap_remove(0));
    }
    assert_eq!(probe.count(Zone::Battlefield, silverquill), 1);
    probe.tap_for_mana("Ancient Tomb");
    // "{1}, {T}: Add one mana of any color." leaves two mana, and that isn't enough.
    let mut two_mana = GameRunner::from_state(probe.runner.state().clone());
    let (.., grouped) = legal_actions_full(two_mana.state());
    let blue = grouped.into_values().flatten().find(|action| {
        matches!(action, GameAction::TapLandForMana { selection, .. }
            if selection.mana_type == ManaType::Blue)
    });
    let blue = blue.expect("Unknown Shores makes blue mana");
    two_mana.act(blue).expect("the tap is legal");
    assert_eq!(two_mana.state().players[0].mana_pool.total(), 2);
    assert!(two_mana.act(GameAction::PassPriority).is_err());
    probe.answer(GameAction::PassPriority);
    probe.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife],
    });
    probe.answer(GameAction::PassPriority);
    assert_eq!((probe.mana_spent(), probe.runner.life(P0)), (3, 16));
}

#[test]
fn life_instead_of_black_mana_counts_for_trinisphere() {
    // K'rrik, Son of Yawgmoth: "For each {B} in a cost, you may pay 2 life rather than pay
    // that mana." The {B} stays in the total: announced as mana, the symbols of Dismember make
    // it three mana, and life can still pay two of them. There is no announcement beforehand,
    // so a prompt from a saved game means the same as before.
    let krrik = "K'rrik, Son of Yawgmoth";
    let mut dismember = board("Dismember", &["Trinisphere", krrik, "Wastes"], 20);
    let life = dismember.cast(&[LifeOnly, LifeOnly], &[PayLife, PayLife]);
    assert_eq!((dismember.mana_spent(), life), (1, 4));
    // Derelor adds a {B}, which life can pay as well.
    let swamps = ["Trinisphere", krrik, "Swamp", "Swamp", "Swamp"];
    let with_derelor = || {
        board_with(&swamps, |scenario| {
            let text = "Black spells you cast cost {B} more to cast.";
            scenario.add_creature_from_oracle(P0, "Derelor", 4, 4, text);
            let db = shared_card_db().expect("the card fixture is committed");
            scenario.add_real_card(P0, "Dismember", Zone::Hand, db)
        })
    };
    for by_life in 1..=3 {
        let choices: Vec<_> = (0..3)
            .map(|nth| if nth < by_life { PayLife } else { PayMana })
            .collect();
        let mut dismember = with_derelor();
        let life = dismember.cast(&[ManaOrLife; 3], &choices);
        assert_eq!(
            (dismember.mana_spent(), life),
            (4 - by_life as u32, 2 * by_life)
        );
    }
}

#[test]
fn a_blue_symbol_under_krrik_is_announced_beside_trinisphere() {
    let probe = |lands: &[&'static str]| {
        let sources = [&["Trinisphere", "K'rrik, Son of Yawgmoth"], lands].concat();
        board("Gitaxian Probe", &sources, 20)
    };
    assert!(probe(&["Wastes", "Wastes"]).offer().is_none());
    let mut three = probe(&["Wastes", "Wastes", "Wastes"]);
    let paid = cast_beside_trinisphere(&mut three, &[LifeOnly], &[PayLife]);
    assert_eq!(paid, (3, 2));
}

#[test]
fn life_beside_trinisphere_is_counted_after_a_replacement_effect() {
    // Bloodletter of Aclazotz: "If an opponent would lose life during your turn, they lose twice
    // that much life instead." Gut Shot takes 4 of the 7 life, and Ancient Tomb would take 4 more.
    let sources = ["Trinisphere", "Ancient Tomb", "Forest", "Forest", "Forest"];
    let creatures = ["Bloodletter of Aclazotz"];
    let mut gut_shot = board_against(&creatures, Zone::Hand, "Gut Shot", &sources, 7);
    gut_shot.runner.state_mut().active_player = P1;
    gut_shot.cast_to_prompt(&[LifeOnly]);
    gut_shot.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife],
    });
    for _ in 0..3 {
        gut_shot.tap_for_mana("Forest");
    }
    gut_shot.answer(GameAction::PassPriority);
    assert_eq!((gut_shot.mana_spent(), gut_shot.runner.life(P0)), (3, 3));
}

#[test]
fn a_life_tax_beside_trinisphere_counts_for_the_last_life() {
    // Terror of the Peaks takes 3 life and Dismember 4 of the 9. Ancient Tomb would take the last
    // 2, so the player taps.
    let sources = ["Trinisphere", "Ancient Tomb", "Forest", "Forest", "Forest"];
    let creatures = ["Terror of the Peaks"];
    let mut dismember = board_against(&creatures, Zone::Hand, "Dismember", &sources, 9);
    dismember.cast_to_prompt(&[LifeOnly, LifeOnly]);
    dismember.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife, PayLife],
    });
    for _ in 0..3 {
        dismember.tap_for_mana("Forest");
    }
    dismember.answer(GameAction::PassPriority);
    assert_eq!((dismember.mana_spent(), dismember.runner.life(P0)), (3, 2));
    // At 4 life, no way of tapping saves the last life, so the Forests are tapped at once.
    let sources = ["Trinisphere", "Forest", "Forest", "Forest"];
    let mut dismember = board("Dismember", &sources, 4);
    dismember.cast_to_prompt(&[LifeOnly, LifeOnly]);
    dismember.answer(GameAction::SubmitPhyrexianChoices {
        choices: vec![PayLife, PayLife],
    });
    assert_eq!((dismember.mana_spent(), dismember.runner.life(P0)), (3, 0));
}

#[test]
fn damage_beside_trinisphere_leaves_the_announced_life() {
    // After the announced life, each player has 1 to 3 life left. Auto-tap would take Ancient
    // Tomb (2 damage) too often: the listed lands pay the three mana, and 1 life is left.
    let tomb = "Ancient Tomb";
    let confluence = "Mana Confluence";
    for (spell, life, by_life, lands, tapped) in [
        // Karplusan Forest makes {C} without damage.
        (
            "Dismember",
            5,
            2,
            &[tomb, "Wastes", "Wastes", "Karplusan Forest"][..],
            &["Wastes", "Wastes", "Karplusan Forest"][..],
        ),
        // One Tomb is needed, two are too many.
        (
            "Gut Shot",
            5,
            1,
            &[tomb, tomb, tomb, "Forest"],
            &[tomb, "Forest"],
        ),
        // Mana Confluence (1 life) is needed for {B}, the Tomb isn't.
        (
            "Dismember",
            4,
            1,
            &[confluence, tomb, "Mountain", "Mountain"],
            &[confluence, "Mountain", "Mountain"],
        ),
    ] {
        let sources = [&["Trinisphere"], lands].concat();
        let mut board = board(spell, &sources, life);
        let symbols = if spell == "Dismember" { 2 } else { 1 };
        let mut choices = vec![PayMana; symbols];
        choices[..by_life].fill(PayLife);
        let options: Vec<_> = choices
            .iter()
            .map(|choice| match choice {
                PayLife => LifeOnly,
                PayMana => ManaOnly,
            })
            .collect();
        board.cast_to_prompt(&options);
        board.answer(GameAction::SubmitPhyrexianChoices { choices });
        for land in tapped {
            board.tap_for_mana(land);
        }
        board.answer(GameAction::PassPriority);
        assert_eq!(
            (board.mana_spent(), board.runner.life(P0)),
            (3, 1),
            "{spell}"
        );
    }
}

#[test]
fn artifacts_tapped_for_a_spell_count_for_trinisphere() {
    // Inspiring Statuary gives Dismember improvise: each artifact tapped pays for {1}.
    let sources = ["Trinisphere", "Inspiring Statuary", "Memnite"];
    let dismember = board("Dismember", &sources, 20);
    assert_eq!(dismember.least_life(), Some(4));
    let dismember = board("Dismember", &sources[..2], 20);
    assert!(dismember.offer().is_none());
}

#[test]
fn artifacts_and_creatures_tapped_for_a_spell_leave_its_life() {
    // Statuary and the Tomb together pay the three mana, but the Tomb deals 2 damage.
    let sources = ["Trinisphere", "Inspiring Statuary", "Ancient Tomb"];
    assert!(board("Gut Shot", &sources, 3).offer().is_none());
    assert_eq!(board("Gut Shot", &sources, 5).least_life(), Some(4));
    // With two more artifacts the Tomb isn't needed.
    let sources = [&sources[..], &["Memnite", "Ornithopter"]].concat();
    assert_eq!(board("Gut Shot", &sources, 3).least_life(), Some(2));
    // Vault Skirge costs {1}{B/P}, and a creature is tapped for {1}.
    let skirge = |life| {
        let mut skirge = board_with(&["Trinisphere", "Ancient Tomb"], |scenario| {
            let text = "Artifact spells you cast have convoke.";
            scenario.add_creature_from_oracle(P0, "Chief Engineer", 1, 3, text);
            let mut skirge = scenario.add_creature_to_hand(P0, "Vault Skirge", 1, 1);
            skirge.with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianBlack],
                generic: 1,
            });
            skirge.as_artifact_creature().id()
        });
        skirge.runner.state_mut().players[0].life = life;
        skirge
    };
    assert!(skirge(3).offer().is_none());
    assert_eq!(skirge(5).least_life(), Some(4));
    // Mana Confluence ("{T}, Pay 1 life: Add one mana of any color.") makes {R}. Life for the
    // symbol would be 1 too much, so the player isn't asked.
    let sources = [
        "Trinisphere",
        "Inspiring Statuary",
        "Mana Confluence",
        "Memnite",
    ];
    let shot = board("Gut Shot", &sources, 2);
    assert_eq!(shot.least_life(), Some(1));
    board("Gut Shot", &sources, 3).cast_to_prompt(&[ManaOrLife]);
}

#[test]
fn a_symbol_of_a_color_that_no_source_makes_is_left_to_life() {
    // Heritage Druid: "Tap three untapped Elves you control: Add {G}{G}{G}." The engine doesn't
    // search every choice of three Elves.
    let elves = [
        "Trinisphere",
        "Heritage Druid",
        "Llanowar Elves",
        "Elvish Mystic",
    ];
    board("Gut Shot", &elves, 20).cast_to_prompt(&[LifeOnly]);
    // So it is where three Forests pay after the announcement.
    let sources = [&elves[..], &["Forest"; 3]].concat();
    board("Gut Shot", &sources, 20).cast_to_prompt(&[LifeOnly]);
}

#[test]
fn the_spell_itself_is_not_discarded_for_its_mana() {
    // Skirge Familiar: "Discard a card: Add {B}." Two Forests and a discarded card pay for Gut
    // Shot, but Gut Shot itself is on the stack by then.
    let sources = ["Trinisphere", "Skirge Familiar", "Forest", "Forest"];
    assert!(board("Gut Shot", &sources, 20).offer().is_none());
    let with_a_card = board_with(&sources, |scenario| {
        let db = shared_card_db().expect("the card fixture is committed");
        scenario.add_real_card(P0, "Island", Zone::Hand, db);
        scenario.add_real_card(P0, "Gut Shot", Zone::Hand, db)
    });
    assert!(with_a_card.offer().is_some());
}

#[test]
fn a_discarded_card_counts_for_its_color_beside_trinisphere() {
    // Bog Witch: "{B}, {T}, Discard a card: Add {B}{B}{B}." Corrupted Grafstone: "{T}: Choose a
    // color of a card in your graveyard. Add one mana of that color." It makes {R} only if
    // Lightning Bolt is discarded, whichever card is the first in hand.
    let sources = ["Trinisphere", "Bog Witch", "Corrupted Grafstone", "Swamp"];
    for hand in [["Memnite", "Lightning Bolt"], ["Lightning Bolt", "Memnite"]] {
        let mut shot = board_with(&sources, |scenario| {
            let db = shared_card_db().expect("the card fixture is committed");
            for card in hand {
                scenario.add_real_card(P0, card, Zone::Hand, db);
            }
            scenario.add_real_card(P0, "Gut Shot", Zone::Hand, db)
        });
        // The Grafstone enters tapped.
        for (_, card) in shot.runner.state_mut().objects.iter_mut() {
            card.tapped = false;
        }
        shot.cast_to_prompt(&[ManaOrLife]);
    }
}

#[test]
fn an_escaped_spell_is_paid_as_before() {
    // Underworld Breach: "The escape cost is equal to the card's mana cost plus exile three
    // other cards from your graveyard." The cards are exiled only when the mana is paid. The
    // {1} that life and the Wastes leave comes from Dimir Aqueduct: Lotus Petal would be
    // sacrificed, and Ancient Tomb's 2 damage would leave too little life.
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
