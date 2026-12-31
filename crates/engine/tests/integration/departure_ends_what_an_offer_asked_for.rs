//! CR 800.4a + CR 608.2d: an object can be offered in an open choice only because of an effect of
//! another player's permanent. When that player leaves, the effect ends, and the object can't be
//! chosen any more: "The player can't choose an option that's illegal or impossible".
//!
//! In each test P1 casts the permanent, P2 casts theirs, and on P0's turn P1 concedes while P0 is
//! choosing. The effects:
//!
//! - March of the Machines: "Each noncreature artifact is an artifact creature with power and
//!   toughness each equal to its mana value."
//! - Painter's Servant: "As this creature enters, choose a color. All cards that aren't on the
//!   battlefield, spells, and permanents are the chosen color in addition to their other colors."
//! - Mycosynth Lattice: "All permanents are artifacts in addition to their other types. …"
//!
//! That an object P1 owned can't be chosen is tested in `departed_owned_objects_leave_the_game`.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, GameRng, GameState, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{left_the_game, shared_card_db};

const P2: PlayerId = PlayerId(2);

/// The ability of Lifebane Zombie that matters here. The card isn't in the card fixture.
const LIFEBANE_ZOMBIE: &str = "When this creature enters, target opponent reveals their hand. You choose a green or white creature card from it and exile that card.";

/// What the players do and have besides lands and a library.
#[derive(Default)]
struct Table {
    /// P1 casts this, and chooses the color if it asks for one.
    p1_casts: &'static str,
    color: &'static str,
    /// P2 casts these, and has these.
    p2_casts: &'static [&'static str],
    p2_has: &'static [(&'static str, Zone)],
    p0_has: &'static [(&'static str, Zone)],
}

struct Game {
    runner: GameRunner,
    color: &'static str,
}

impl Table {
    /// P1 and P2 take their turns, and P0's begins.
    fn play(&self) -> Game {
        let db = shared_card_db().expect("the integration card fixture is committed");
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P1, self.p1_casts, Zone::Hand, db);
        for (player, cards) in [(P0, self.p0_has), (P2, self.p2_has)] {
            for (card, zone) in cards {
                if *card == "Lifebane Zombie" {
                    scenario
                        .add_creature_to_hand_from_oracle(P0, card, 3, 1, LIFEBANE_ZOMBIE)
                        .id();
                } else {
                    scenario.add_real_card(player, card, *zone, db);
                }
            }
        }
        for card in self.p2_casts {
            scenario.add_real_card(P2, card, Zone::Hand, db);
        }
        for player in [P0, P1, P2] {
            for land in ["Plains", "Island", "Swamp", "Mountain"] {
                for _ in 0..3 {
                    scenario.add_real_card(player, land, Zone::Battlefield, db);
                }
            }
            for _ in 0..5 {
                scenario.add_real_card(player, "Forest", Zone::Library, db);
            }
        }
        // Contamination has P1's lands produce {B}.
        let blue = vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 6];
        scenario.with_mana_pool(P1, blue);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        let mut game = Game {
            runner,
            color: self.color,
        };
        game.cast(P1, self.p1_casts);
        game.play_on(None, |state| {
            state.stack.is_empty() && state.waiting_for == WaitingFor::Priority { player: P1 }
        });
        for card in self.p2_casts {
            game.play_on(None, |state| {
                state.active_player == P2
                    && state.phase == Phase::PreCombatMain
                    && state.stack.is_empty()
                    && state.waiting_for == WaitingFor::Priority { player: P2 }
            });
            game.cast(P2, card);
        }
        game.play_on(None, |state| state.active_player == P0);
        game
    }
}

impl Game {
    fn state(&self) -> &GameState {
        self.runner.state()
    }

    /// The object of this name. The tests don't use two of one.
    fn find(&self, name: &str) -> ObjectId {
        let mut found = self
            .state()
            .objects
            .values()
            .filter(|object| object.name == name)
            .map(|object| object.id);
        let id = found.next().unwrap_or_else(|| panic!("no {name}"));
        assert_eq!(found.next(), None, "two of {name}");
        id
    }

    fn cast(&mut self, player: PlayerId, card: &str) {
        let object_id = self.state().players[usize::from(player.0)]
            .hand
            .iter()
            .copied()
            .find(|id| self.state().objects[id].name == card)
            .unwrap_or_else(|| panic!("{player:?} holds {card}"));
        let card_id = self.state().objects[&object_id].card_id;
        self.runner
            .act(GameAction::CastSpell {
                object_id,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap_or_else(|error| panic!("{player:?} casts {card}: {error:?}"));
    }

    /// Nobody does anything, "may" is answered with yes, and `target` is the target, until `reached`.
    fn play_on(&mut self, target: Option<TargetRef>, reached: impl Fn(&GameState) -> bool) {
        for _ in 0..120 {
            let state = self.state();
            if reached(state) {
                return;
            }
            let action = match &state.waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                WaitingFor::NamedChoice { .. } => GameAction::ChooseOption {
                    choice: self.color.to_string(),
                },
                WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::UnlessPayment { .. } => GameAction::PayUnlessCost { pay: true },
                WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                    GameAction::ChooseTarget {
                        target: target.clone(),
                    }
                }
                other => panic!("unexpected prompt: {other:?}"),
            };
            self.runner.act(action).expect("the answer is legal");
        }
        panic!("not reached: {:?}", self.state().waiting_for);
    }

    fn play_on_to(&mut self, target: Option<TargetRef>, prompt: &str) {
        self.play_on(target, |state| state.waiting_for.variant_name() == prompt);
        assert_eq!(self.state().waiting_for.acting_player(), Some(P0));
    }

    fn p0s_main_phase(&mut self) {
        self.play_on(None, |state| {
            state.active_player == P0
                && state.phase == Phase::PreCombatMain
                && state.waiting_for == WaitingFor::Priority { player: P0 }
        });
    }

    /// The objects P0 is offered, by name.
    fn offered(&self) -> Vec<String> {
        let ids: Vec<ObjectId> = match &self.state().waiting_for {
            WaitingFor::CopyTargetChoice { valid_targets, .. } => valid_targets.clone(),
            WaitingFor::DamageSourceChoice { options, .. } => options.clone(),
            WaitingFor::RevealChoice { cards, .. }
            | WaitingFor::ChooseFromZoneChoice { cards, .. }
            | WaitingFor::EffectZoneChoice { cards, .. } => cards.clone(),
            WaitingFor::WardSacrificeChoice { permanents, .. }
            | WaitingFor::UnlessBounceChoice { permanents, .. } => permanents.clone(),
            WaitingFor::ChooseRingBearer { candidates, .. } => candidates.clone(),
            WaitingFor::ChooseObjectsSelection { eligible, .. } => eligible
                .iter()
                .filter_map(|target| match target {
                    TargetRef::Object(id) => Some(*id),
                    TargetRef::Player(_) => None,
                })
                .collect(),
            other => panic!("nothing is offered: {other:?}"),
        };
        let mut names: Vec<String> = ids
            .iter()
            .map(|id| self.state().objects[id].name.clone())
            .collect();
        names.sort();
        names
    }

    fn offers(&self, name: &str) -> bool {
        self.offered().iter().any(|offered| offered == name)
    }

    /// P1 leaves with the permanent, and the game is saved and restored.
    fn p1_leaves(&mut self, permanent: &str) {
        let permanent = self.find(permanent);
        self.runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("a player may concede at any time");
        assert!(left_the_game(self.state(), permanent), "reach: P1 left");
        let saved = serde_json::to_value(PersistedGameState::capture(self.state().clone()))
            .expect("the game saves");
        let restored = serde_json::from_value::<PersistedGameState>(saved)
            .expect("the save parses")
            .into_game_state()
            .expect("the save restores");
        self.runner = GameRunner::from_state(restored);
    }

    fn refuses(&self, action: GameAction) {
        let mut runner = GameRunner::from_state(self.state().clone());
        assert!(runner.act(action.clone()).is_err(), "{action:?} is illegal");
    }

    fn answer(&mut self, action: GameAction) {
        self.runner.act(action).expect("the answer is legal");
    }

    fn p0_has_priority(&self) {
        let state = self.state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
    }

    fn zone_of(&self, name: &str) -> Zone {
        self.state().objects[&self.find(name)].zone
    }
}

fn choose(id: ObjectId) -> GameAction {
    GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    }
}

/// How P0 comes to choose what to copy.
#[derive(Clone, Copy, Debug)]
enum Copying {
    Casting(&'static str),
    Embalming(&'static str),
}

/// CR 614.12a + CR 707.5: "copy of any creature on the battlefield" (Clone), and the same choice for a
/// token (Vizier of Many Faces, embalmed), for the creature an Aura enchants (Metamorphic Alteration)
/// and for tokens about to be created (Esix, Fractal Bloom). P2 controls Servo Schematic and the Servo
/// it created. Only the Servo is still a creature after P1 left with March of the Machines.
#[test]
fn an_artifact_that_was_a_creature_only_for_p1s_march_is_not_copied() {
    for (how, p0_has) in [
        (
            Copying::Casting("Clone"),
            &[("Clone", Zone::Hand)] as &'static [_],
        ),
        (
            Copying::Embalming("Vizier of Many Faces"),
            &[("Vizier of Many Faces", Zone::Graveyard)],
        ),
        (
            Copying::Casting("Metamorphic Alteration"),
            &[("Metamorphic Alteration", Zone::Hand)],
        ),
        (
            Copying::Casting("Raise the Alarm"),
            &[
                ("Raise the Alarm", Zone::Hand),
                ("Esix, Fractal Bloom", Zone::Battlefield),
            ],
        ),
    ] {
        let mut game = Table {
            p1_casts: "March of the Machines",
            p2_casts: &["Servo Schematic"],
            p0_has,
            ..Table::default()
        }
        .play();
        let (schematic, servo) = (game.find("Servo Schematic"), game.find("Servo"));
        p0_chooses_what_to_copy(&mut game, how, servo);
        assert_eq!(
            game.offered(),
            ["Servo", "Servo Schematic"],
            "reach: {how:?}"
        );
        game.p1_leaves("March of the Machines");
        assert_eq!(game.offered(), ["Servo"], "{how:?}");
        game.refuses(choose(schematic));
        game.answer(choose(servo));
        game.p0_has_priority();
        let servos = game
            .state()
            .objects
            .values()
            .filter(|object| object.zone == Zone::Battlefield && object.name == "Servo")
            .count();
        let expected = match how {
            Copying::Casting("Raise the Alarm") => 3,
            Copying::Casting("Metamorphic Alteration") => 1,
            Copying::Casting(_) | Copying::Embalming(_) => 2,
        };
        assert_eq!(servos, expected, "{how:?}");
    }
}

/// The same with nothing but Sol Ring to copy: no creature is left, so nothing is copied (CR 609.3).
/// Clone and the Vizier token are 0/0 (CR 704.5f), and the Aura enchants no creature (CR 704.5m).
#[test]
fn nothing_is_copied_if_no_creature_is_left_without_p1s_march() {
    for (how, p0_has) in [
        (
            Copying::Casting("Clone"),
            &[("Clone", Zone::Hand)] as &'static [_],
        ),
        (
            Copying::Embalming("Vizier of Many Faces"),
            &[("Vizier of Many Faces", Zone::Graveyard)],
        ),
        (
            Copying::Casting("Metamorphic Alteration"),
            &[("Metamorphic Alteration", Zone::Hand)],
        ),
        (
            Copying::Casting("Raise the Alarm"),
            &[
                ("Raise the Alarm", Zone::Hand),
                ("Esix, Fractal Bloom", Zone::Battlefield),
            ],
        ),
    ] {
        let mut game = Table {
            p1_casts: "March of the Machines",
            p2_has: &[("Sol Ring", Zone::Battlefield)],
            p0_has,
            ..Table::default()
        }
        .play();
        let ring = game.find("Sol Ring");
        p0_chooses_what_to_copy(&mut game, how, ring);
        assert_eq!(game.offered(), ["Sol Ring"], "reach: {how:?}");
        game.p1_leaves("March of the Machines");
        game.p0_has_priority();
        assert!(
            game.state().objects.values().all(|object| !object.is_token),
            "{how:?}: no token is left"
        );
        let (Copying::Casting(card) | Copying::Embalming(card)) = how;
        let zone = match how {
            Copying::Casting(_) => Zone::Graveyard,
            Copying::Embalming(_) => Zone::Exile,
        };
        assert_eq!(game.zone_of(card), zone, "{how:?}");
        game.answer(GameAction::PassPriority);
    }
}

fn p0_chooses_what_to_copy(game: &mut Game, how: Copying, enchanted: ObjectId) {
    game.p0s_main_phase();
    match how {
        Copying::Casting(card) => game.cast(P0, card),
        Copying::Embalming(card) => {
            let card = game.find(card);
            let embalm = legal_actions_full(game.state())
                .2
                .remove(&card)
                .into_iter()
                .flatten()
                .find(|action| matches!(action, GameAction::ActivateAbility { .. }))
                .expect("P0 may embalm the card");
            game.answer(embalm);
        }
    }
    game.play_on_to(Some(TargetRef::Object(enchanted)), "CopyTargetChoice");
}

/// CR 609.7a: Circle of Protection: Red: "{1}: The next time a red source of your choice would deal
/// damage to you this turn, prevent that damage." P1's Painter's Servant made everything red. After P1
/// left, only Shivan Dragon is, and P2's Runeclaw Bear isn't.
#[test]
fn a_source_that_was_red_only_for_p1s_painter_is_not_chosen() {
    for p2_has in [
        &[
            ("Runeclaw Bear", Zone::Battlefield),
            ("Shivan Dragon", Zone::Battlefield),
        ] as &'static [_],
        &[("Runeclaw Bear", Zone::Battlefield)],
    ] {
        let mut game = Table {
            p1_casts: "Painter's Servant",
            color: "Red",
            p2_has,
            p0_has: &[("Circle of Protection: Red", Zone::Battlefield)],
            ..Table::default()
        }
        .play();
        game.p0s_main_phase();
        let (circle, bear) = (
            game.find("Circle of Protection: Red"),
            game.find("Runeclaw Bear"),
        );
        game.answer(GameAction::ActivateAbility {
            source_id: circle,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        });
        game.play_on_to(None, "DamageSourceChoice");
        assert!(game.offers("Runeclaw Bear"), "reach");
        game.p1_leaves("Painter's Servant");
        if p2_has.len() > 1 {
            assert_eq!(game.offered(), ["Shivan Dragon"]);
            game.refuses(GameAction::ChooseDamageSource { source: bear });
            let dragon = game.find("Shivan Dragon");
            game.answer(GameAction::ChooseDamageSource { source: dragon });
        }
        // With no red source left, there is nothing to choose, and nothing is prevented.
        game.p0_has_priority();
        game.answer(GameAction::PassPriority);
    }
}

/// Lifebane Zombie: "… You choose a green or white creature card from it and exile that card." P1's
/// Painter's Servant made P2's Shivan Dragon green. After P1 left, P0 can choose only Serra Angel, or
/// nothing if P2 doesn't hold her.
#[test]
fn a_card_in_hand_that_was_green_only_for_p1s_painter_is_not_chosen() {
    for p2_has in [
        &[("Shivan Dragon", Zone::Hand), ("Serra Angel", Zone::Hand)] as &'static [_],
        &[("Shivan Dragon", Zone::Hand)],
    ] {
        let mut game = Table {
            p1_casts: "Painter's Servant",
            color: "Green",
            p2_has,
            p0_has: &[("Lifebane Zombie", Zone::Hand)],
            ..Table::default()
        }
        .play();
        game.p0s_main_phase();
        game.cast(P0, "Lifebane Zombie");
        game.play_on_to(Some(TargetRef::Player(P2)), "RevealChoice");
        assert_eq!(game.offered().len(), p2_has.len(), "reach");
        game.p1_leaves("Painter's Servant");
        if p2_has.len() > 1 {
            assert_eq!(game.offered(), ["Serra Angel"]);
            let (angel, dragon) = (game.find("Serra Angel"), game.find("Shivan Dragon"));
            game.refuses(GameAction::SelectCards {
                cards: vec![dragon],
            });
            game.answer(GameAction::SelectCards { cards: vec![angel] });
            assert_eq!(game.zone_of("Serra Angel"), Zone::Exile);
        }
        game.p0_has_priority();
        assert_eq!(game.zone_of("Shivan Dragon"), Zone::Hand);
    }
}

/// Zenos yae Galvus: "When Zenos yae Galvus enters, choose a creature an opponent controls. …" P2's
/// Servo Schematic isn't one after P1 left with March of the Machines.
#[test]
fn zenos_does_not_choose_an_artifact_that_was_a_creature_only_for_p1s_march() {
    let mut game = Table {
        p1_casts: "March of the Machines",
        p2_casts: &["Servo Schematic"],
        p0_has: &[("Zenos yae Galvus", Zone::Hand)],
        ..Table::default()
    }
    .play();
    let (schematic, servo) = (game.find("Servo Schematic"), game.find("Servo"));
    game.p0s_main_phase();
    game.cast(P0, "Zenos yae Galvus");
    game.play_on_to(None, "ChooseObjectsSelection");
    assert_eq!(game.offered(), ["Servo", "Servo Schematic"], "reach");
    game.p1_leaves("March of the Machines");
    assert_eq!(game.offered(), ["Servo"]);
    game.refuses(choose(schematic));
    game.answer(choose(servo));
    game.p0_has_priority();
    assert_eq!(game.zone_of("Servo"), Zone::Battlefield, "it got no -2/-2");
}

/// Wicked Guardian: "When this creature enters, you may have it deal 2 damage to another creature you
/// control. If you do, draw a card." P0 said yes, and P1 leaves with March of the Machines. P0 chooses
/// among the other creatures that are left. A single one is dealt the damage, and with none no damage
/// is dealt and no card is drawn.
#[test]
fn wicked_guardian_damages_only_what_is_still_a_creature() {
    for (p0_has, left) in [
        (
            &[
                ("Wicked Guardian", Zone::Hand),
                ("Sol Ring", Zone::Battlefield),
                ("Serra Angel", Zone::Battlefield),
                ("Shivan Dragon", Zone::Battlefield),
            ] as &'static [_],
            2,
        ),
        (
            &[
                ("Wicked Guardian", Zone::Hand),
                ("Sol Ring", Zone::Battlefield),
                ("Serra Angel", Zone::Battlefield),
            ],
            1,
        ),
        (
            &[
                ("Wicked Guardian", Zone::Hand),
                ("Sol Ring", Zone::Battlefield),
                ("Mind Stone", Zone::Battlefield),
            ],
            0,
        ),
    ] {
        let mut game = Table {
            p1_casts: "March of the Machines",
            p0_has,
            ..Table::default()
        }
        .play();
        game.p0s_main_phase();
        game.cast(P0, "Wicked Guardian");
        game.play_on_to(None, "ChooseObjectsSelection");
        assert_eq!(game.offered().len(), p0_has.len() - 1, "reach");
        let hand = game.state().players[0].hand.len();
        game.p1_leaves("March of the Machines");
        if left > 1 {
            assert_eq!(game.offered(), ["Serra Angel", "Shivan Dragon"]);
            let ring = game.find("Sol Ring");
            game.refuses(choose(ring));
            let angel = game.find("Serra Angel");
            game.answer(choose(angel));
        }
        game.p0_has_priority();
        let state = game.state();
        let damaged: Vec<(&str, u32)> = state
            .objects
            .values()
            .map(|object| (object.name.as_str(), object.damage_marked(Reader::Outside)))
            .filter(|(_, damage)| *damage > 0)
            .collect();
        let expected: &[(&str, u32)] = if left > 0 { &[("Serra Angel", 2)] } else { &[] };
        assert_eq!(damaged, expected);
        assert_eq!(state.players[0].hand.len(), hand + usize::from(left > 0));
    }
}

/// Dyadrine, Synthesis Amalgam: "Whenever you attack, you may remove a +1/+1 counter from each of two
/// creatures you control. If you do, draw a card and create a 2/2 colorless Robot artifact creature
/// token." P0 said yes, and P1 leaves with March of the Machines. Sol Ring has a counter but isn't a
/// creature any more. One creature isn't two, so nothing is chosen, removed, drawn or created.
#[test]
fn dyadrine_removes_no_counter_if_only_one_creature_is_left() {
    let mut game = Table {
        p1_casts: "March of the Machines",
        p0_has: &[
            ("Dyadrine, Synthesis Amalgam", Zone::Battlefield),
            ("Sol Ring", Zone::Battlefield),
        ],
        ..Table::default()
    }
    .play();
    let (dyadrine, ring) = (
        game.find("Dyadrine, Synthesis Amalgam"),
        game.find("Sol Ring"),
    );
    for id in [dyadrine, ring] {
        let object = game.runner.state_mut().objects.get_mut(&id).unwrap();
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 3);
    }
    game.p0s_main_phase();
    while !matches!(
        game.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        game.answer(GameAction::PassPriority);
    }
    game.answer(GameAction::DeclareAttackers {
        attacks: vec![(dyadrine, AttackTarget::Player(P2))],
        bands: vec![],
    });
    game.play_on_to(None, "ChooseObjectsSelection");
    assert_eq!(
        game.offered(),
        ["Dyadrine, Synthesis Amalgam", "Sol Ring"],
        "reach"
    );
    let hand = game.state().players[0].hand.len();
    game.p1_leaves("March of the Machines");
    assert!(game.offered().is_empty());
    game.answer(GameAction::SelectTargets { targets: vec![] });
    let state = game.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.players[0].hand.len(), hand);
    assert!(state.objects.values().all(|object| !object.is_token));
    for id in [dyadrine, ring] {
        let counters = state.objects[&id].counters(Reader::Outside);
        assert_eq!(counters.get(&CounterType::Plus1Plus1), Some(&3));
    }
}

/// Call the Spirit Dragons: "At the beginning of your upkeep, for each color, put a +1/+1 counter on a
/// Dragon you control of that color. …" P1's Painter's Servant made P0's two red Dragons blue, and P1
/// leaves while P0 chooses the blue one. There is none any more, so P0 goes on with the red one.
#[test]
fn a_dragon_that_was_blue_only_for_p1s_painter_gets_no_counter_for_blue() {
    let mut game = Table {
        p1_casts: "Painter's Servant",
        color: "Blue",
        p0_has: &[
            ("Call the Spirit Dragons", Zone::Battlefield),
            ("Shivan Dragon", Zone::Battlefield),
            ("Dragon Whelp", Zone::Battlefield),
        ],
        ..Table::default()
    }
    .play();
    let (shivan, whelp) = (game.find("Shivan Dragon"), game.find("Dragon Whelp"));
    game.play_on_to(None, "ChooseFromZoneChoice");
    assert_eq!(game.offered(), ["Dragon Whelp", "Shivan Dragon"], "reach");
    game.p1_leaves("Painter's Servant");
    assert_eq!(game.offered(), ["Dragon Whelp", "Shivan Dragon"], "red");
    game.answer(GameAction::SelectCards {
        cards: vec![shivan],
    });
    game.p0_has_priority();
    let counters = |id: ObjectId| {
        game.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    assert_eq!((counters(shivan), counters(whelp)), (1, 0));
}

/// CR 118.3: Contamination: "At the beginning of your upkeep, sacrifice this enchantment unless you
/// sacrifice a creature." P0 agreed, and P1 leaves with March of the Machines. Sol Ring can't be
/// sacrificed for it. With Serra Angel P0 can still pay; without her Contamination is sacrificed.
#[test]
fn an_artifact_that_was_a_creature_only_for_p1s_march_does_not_pay_an_unless_cost() {
    for (p0_has, payable) in [
        (
            &[
                ("Contamination", Zone::Battlefield),
                ("Sol Ring", Zone::Battlefield),
                ("Serra Angel", Zone::Battlefield),
            ] as &'static [_],
            true,
        ),
        (
            &[
                ("Contamination", Zone::Battlefield),
                ("Sol Ring", Zone::Battlefield),
            ],
            false,
        ),
    ] {
        let mut game = Table {
            p1_casts: "March of the Machines",
            p0_has,
            ..Table::default()
        }
        .play();
        game.play_on_to(None, "WardSacrificeChoice");
        assert_eq!(game.offered().len(), p0_has.len() - 1, "reach");
        game.p1_leaves("March of the Machines");
        if payable {
            assert_eq!(game.offered(), ["Serra Angel"]);
            let (angel, ring) = (game.find("Serra Angel"), game.find("Sol Ring"));
            game.refuses(GameAction::SelectCards { cards: vec![ring] });
            game.answer(GameAction::SelectCards { cards: vec![angel] });
            assert_eq!(game.zone_of("Serra Angel"), Zone::Graveyard);
        }
        game.p0_has_priority();
        let contamination = if payable {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(game.zone_of("Contamination"), contamination);
        assert_eq!(game.zone_of("Sol Ring"), Zone::Battlefield);
    }
}

/// Glint Hawk: "When this creature enters, sacrifice it unless you return an artifact you control to
/// its owner's hand." P1's Mycosynth Lattice made everything an artifact. After P1 left, only Sol Ring
/// is one.
#[test]
fn a_permanent_that_was_an_artifact_only_for_p1s_lattice_is_not_returned() {
    let mut game = Table {
        p1_casts: "Mycosynth Lattice",
        p0_has: &[
            ("Glint Hawk", Zone::Hand),
            ("Sol Ring", Zone::Battlefield),
            ("Serra Angel", Zone::Battlefield),
        ],
        ..Table::default()
    }
    .play();
    game.p0s_main_phase();
    game.cast(P0, "Glint Hawk");
    game.play_on_to(None, "UnlessBounceChoice");
    assert!(game.offers("Serra Angel"), "reach");
    game.p1_leaves("Mycosynth Lattice");
    assert_eq!(game.offered(), ["Sol Ring"]);
    let (angel, ring) = (game.find("Serra Angel"), game.find("Sol Ring"));
    game.refuses(GameAction::SelectCards { cards: vec![angel] });
    game.answer(GameAction::SelectCards { cards: vec![ring] });
    game.p0_has_priority();
    assert_eq!(game.zone_of("Glint Hawk"), Zone::Battlefield);
    assert_eq!(game.zone_of("Sol Ring"), Zone::Hand);
}

/// Harvest Wurm: "When this creature enters, sacrifice it unless you return a basic land card from your
/// graveyard to your hand." The departure of another player changes nothing about that choice.
#[test]
fn harvest_wurms_choice_in_the_graveyard_outlasts_another_players_departure() {
    let mut game = Table {
        p1_casts: "March of the Machines",
        p0_has: &[
            ("Harvest Wurm", Zone::Hand),
            ("Snow-Covered Forest", Zone::Graveyard),
            ("Tropical Island", Zone::Battlefield),
        ],
        ..Table::default()
    }
    .play();
    game.p0s_main_phase();
    game.cast(P0, "Harvest Wurm");
    game.play_on_to(None, "UnlessBounceChoice");
    game.p1_leaves("March of the Machines");
    assert_eq!(game.offered(), ["Snow-Covered Forest"]);
    let forest = game.find("Snow-Covered Forest");
    game.answer(GameAction::SelectCards {
        cards: vec![forest],
    });
    game.p0_has_priority();
    assert_eq!(game.zone_of("Harvest Wurm"), Zone::Battlefield);
    assert_eq!(game.zone_of("Snow-Covered Forest"), Zone::Hand);
}

/// The choices of a permanent to sacrifice, return or blight. P0 controls Sol Ring and Serra Angel, and
/// only the Angel is a creature after P1 left with March of the Machines.
///
/// - Eldrazi Monument: "At the beginning of your upkeep, sacrifice a creature. If you can't, sacrifice this
///   artifact."
/// - Thunder-Thrash Elder: "Devour 3 (As this creature enters, you may sacrifice any number of creatures. …)"
/// - Shrieking Drake: "When this creature enters, return a creature you control to its owner's hand."
/// - Sinister Gnarlbark: "At the beginning of your end step, draw a card and blight 1."
#[test]
fn an_artifact_that_was_a_creature_only_for_p1s_march_is_not_sacrificed_returned_or_blighted() {
    for (card, zone, offered) in [
        (
            "Eldrazi Monument",
            Zone::Battlefield,
            &["Serra Angel"] as &[&str],
        ),
        ("Thunder-Thrash Elder", Zone::Hand, &["Serra Angel"]),
        (
            "Shrieking Drake",
            Zone::Hand,
            &["Serra Angel", "Shrieking Drake"],
        ),
        (
            "Sinister Gnarlbark",
            Zone::Battlefield,
            &["Serra Angel", "Sinister Gnarlbark"],
        ),
    ] {
        let mut game = Table {
            p1_casts: "March of the Machines",
            p0_has: match (card, zone) {
                ("Eldrazi Monument", _) => &[
                    ("Eldrazi Monument", Zone::Battlefield),
                    ("Sol Ring", Zone::Battlefield),
                    ("Serra Angel", Zone::Battlefield),
                ],
                ("Thunder-Thrash Elder", _) => &[
                    ("Thunder-Thrash Elder", Zone::Hand),
                    ("Sol Ring", Zone::Battlefield),
                    ("Serra Angel", Zone::Battlefield),
                ],
                ("Shrieking Drake", _) => &[
                    ("Shrieking Drake", Zone::Hand),
                    ("Sol Ring", Zone::Battlefield),
                    ("Serra Angel", Zone::Battlefield),
                ],
                _ => &[
                    ("Sinister Gnarlbark", Zone::Battlefield),
                    ("Sol Ring", Zone::Battlefield),
                    ("Serra Angel", Zone::Battlefield),
                ],
            },
            ..Table::default()
        }
        .play();
        if zone == Zone::Hand {
            game.p0s_main_phase();
            game.cast(P0, card);
        }
        game.play_on_to(None, "EffectZoneChoice");
        assert!(game.offers("Sol Ring"), "reach: {card}");
        game.p1_leaves("March of the Machines");
        assert_eq!(game.offered(), offered, "{card}");
        let (ring, angel) = (game.find("Sol Ring"), game.find("Serra Angel"));
        game.refuses(GameAction::SelectCards { cards: vec![ring] });
        game.answer(GameAction::SelectCards { cards: vec![angel] });
        assert_eq!(
            game.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        assert_eq!(game.zone_of("Sol Ring"), Zone::Battlefield, "{card}");
    }
}

/// CR 609.3: the same with creatures P1 owns and P0 controls, which leave the game with P1. P0 isn't
/// asked for one that isn't there. Eldrazi Monument's "If you can't" follows.
#[test]
fn a_departed_players_creatures_are_not_sacrificed_to_eldrazi_monument() {
    for owns_one in [true, false] {
        let db = shared_card_db().expect("the integration card fixture is committed");
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::End);
        let monument = scenario.add_real_card(P0, "Eldrazi Monument", Zone::Battlefield, db);
        for name in ["Borrowed Bear", "Borrowed Giant"] {
            scenario.add_creature(P1, name, 2, 2).controlled_by(P0);
        }
        let own =
            owns_one.then(|| scenario.add_real_card(P0, "Serra Angel", Zone::Battlefield, db));
        for player in [P0, P1, P2] {
            for _ in 0..5 {
                scenario.add_real_card(player, "Forest", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = P2;
        state.priority_player = P2;
        state.waiting_for = WaitingFor::Priority { player: P2 };
        let mut game = Game { runner, color: "" };
        game.play_on_to(None, "EffectZoneChoice");
        assert_eq!(game.offered().len(), 2 + usize::from(owns_one), "reach");
        game.p1_leaves("Borrowed Bear");
        if let Some(own) = own {
            assert_eq!(game.offered(), ["Serra Angel"]);
            game.answer(GameAction::SelectCards { cards: vec![own] });
            assert_eq!(game.zone_of("Serra Angel"), Zone::Graveyard);
        }
        game.p0_has_priority();
        let expected = if owns_one {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(game.state().objects[&monument].zone, expected);
    }
}

/// CR 118.12: Leviathan: "At the beginning of your upkeep, you may sacrifice two Islands. If you do, untap
/// this creature." P0 said yes, and P1 leaves with two of the three Islands. One isn't two: P0 keeps it,
/// and Leviathan stays tapped.
#[test]
fn leviathan_stays_tapped_if_a_departure_left_one_island() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::End);
    let leviathan = scenario.add_real_card(P0, "Leviathan", Zone::Battlefield, db);
    let own = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    for name in ["Borrowed Island", "Other Borrowed Island"] {
        scenario
            .add_land(P1, name)
            .with_subtypes(vec!["Island"])
            .controlled_by(P0);
    }
    for player in [P0, P1, P2] {
        for _ in 0..5 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.objects.get_mut(&leviathan).unwrap().tapped = true;
    state.active_player = P2;
    state.priority_player = P2;
    state.waiting_for = WaitingFor::Priority { player: P2 };
    let mut game = Game { runner, color: "" };
    game.play_on_to(None, "EffectZoneChoice");
    assert_eq!(game.offered().len(), 3, "reach");
    game.p1_leaves("Borrowed Island");
    game.p0_has_priority();
    let state = game.state();
    assert_eq!(state.objects[&own].zone, Zone::Battlefield);
    assert!(state.objects[&leviathan].tapped);
}

/// Thunderwave: "Roll a d20. … 10—19 | You may choose a creature. Thunderwave deals 3 damage to each
/// creature not chosen this way. …" The instruction that asks is the result of a die roll (CR 706.1).
#[test]
fn thunderwave_spares_no_artifact_that_was_a_creature_only_for_p1s_march() {
    let mut game = Table {
        p1_casts: "March of the Machines",
        p0_has: &[
            ("Thunderwave", Zone::Hand),
            ("Sol Ring", Zone::Battlefield),
            ("Serra Angel", Zone::Battlefield),
        ],
        ..Table::default()
    }
    .play();
    game.p0s_main_phase();
    let before = game.state().clone();
    for seed in 0..64 {
        game.runner = GameRunner::from_state(before.clone());
        game.runner.state_mut().rng = GameRng::seed_from_u64(seed);
        game.cast(P0, "Thunderwave");
        game.play_on(None, |state| {
            state.stack.is_empty() && state.waiting_for.acting_player() == Some(P0)
        });
        if matches!(
            game.state().waiting_for,
            WaitingFor::ChooseObjectsSelection { .. }
        ) {
            assert_eq!(game.offered(), ["Serra Angel", "Sol Ring"], "reach");
            game.p1_leaves("March of the Machines");
            assert_eq!(game.offered(), ["Serra Angel"]);
            return;
        }
    }
    panic!("no roll from 10 to 19");
}

/// CR 701.54a: "choose a creature you control as your Ring-bearer" (Birthday Escape: "Draw a card. The
/// Ring tempts you."). Sol Ring isn't a creature after P1 left with March of the Machines.
#[test]
fn an_artifact_that_was_a_creature_only_for_p1s_march_is_no_ring_bearer() {
    let mut game = Table {
        p1_casts: "March of the Machines",
        p0_has: &[
            ("Birthday Escape", Zone::Hand),
            ("Sol Ring", Zone::Battlefield),
            ("Serra Angel", Zone::Battlefield),
            ("Shivan Dragon", Zone::Battlefield),
        ],
        ..Table::default()
    }
    .play();
    game.p0s_main_phase();
    game.cast(P0, "Birthday Escape");
    game.play_on_to(None, "ChooseRingBearer");
    assert_eq!(game.offered().len(), 3, "reach");
    game.p1_leaves("March of the Machines");
    assert_eq!(game.offered(), ["Serra Angel", "Shivan Dragon"]);
    let (angel, ring) = (game.find("Serra Angel"), game.find("Sol Ring"));
    game.refuses(GameAction::ChooseRingBearer { target: ring });
    game.answer(GameAction::ChooseRingBearer { target: angel });
    game.p0_has_priority();
}

/// P0 controls two creatures P1 owns, and is choosing among them when P1 leaves with them. No open choice
/// names an object that isn't in the game, whether P0 has a creature of their own or not, and P0 can
/// finish what they were doing.
///
/// - Birthday Escape: "… The Ring tempts you."
/// - Cataclysm: "Each player chooses from among the permanents they control an artifact, a creature, an
///   enchantment, and a land, then sacrifices the rest."
/// - Slaughter the Strong: "Each player chooses any number of creatures they control with total power 4 or
///   less, then sacrifices all other creatures they control."
/// - Razia's Purification: "Each player chooses three permanents they control, then sacrifices the rest."
/// - Last Thoughts: "Draw a card. Cipher …"
/// - Wingcrafter: "Soulbond …"
/// - Rent Is Due: "At the beginning of your end step, you may tap two untapped creatures and/or Treasures
///   you control. If you do, draw a card. Otherwise, sacrifice this enchantment."
/// - Steady Progress: "Proliferate. … Draw a card."
#[test]
fn no_open_choice_names_what_p1_took_along() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    for (card, zone, prompt) in [
        ("Birthday Escape", Zone::Hand, "ChooseRingBearer"),
        ("Cataclysm", Zone::Hand, "CategoryChoice"),
        (
            "Slaughter the Strong",
            Zone::Hand,
            "KeepWithinTotalPowerChoice",
        ),
        (
            "Razia's Purification",
            Zone::Hand,
            "KeepExactPermanentsChoice",
        ),
        ("Last Thoughts", Zone::Hand, "CipherEncodeChoice"),
        ("Wingcrafter", Zone::Hand, "PairChoice"),
        ("Rent Is Due", Zone::Battlefield, "PayCost"),
        ("Steady Progress", Zone::Hand, "ProliferateChoice"),
    ] {
        for owns_one in [false, true] {
            let case = format!("{card}, own creature: {owns_one}");
            let mut scenario = GameScenario::new_n_player(3, 42);
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_real_card(P0, card, zone, db);
            let mut borrowed = Vec::new();
            for name in ["Borrowed Bear", "Borrowed Giant"] {
                let mut creature = scenario.add_creature(P1, name, 2, 2);
                creature.controlled_by(P0).with_plus_counters(1);
                borrowed.push(creature.id());
            }
            if owns_one {
                scenario.add_real_card(P0, "Serra Angel", Zone::Battlefield, db);
            }
            for land in ["Plains", "Island", "Swamp", "Mountain"] {
                scenario.add_real_card(P0, land, Zone::Battlefield, db);
                scenario.add_real_card(P0, land, Zone::Battlefield, db);
            }
            for player in [P0, P1, P2] {
                for _ in 0..5 {
                    scenario.add_real_card(player, "Forest", Zone::Library, db);
                }
            }
            let mut game = Game {
                runner: scenario.build(),
                color: "",
            };
            if zone == Zone::Hand {
                game.cast(P0, card);
            }
            game.play_on_to(None, prompt);
            game.p1_leaves("Borrowed Bear");
            for _ in 0..12 {
                let state = game.state();
                let asked = serde_json::to_string(&state.waiting_for).expect("a prompt serializes");
                let options = legal_actions(state);
                assert!(!options.is_empty(), "{case}: P0 can answer {asked}");
                for option in &options {
                    let option = format!("{option:?}");
                    for id in &borrowed {
                        assert!(!option.contains(&format!("{id:?}")), "{case}: {option}");
                    }
                }
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    break;
                }
                game.answer(options[0].clone());
            }
            let state = game.state();
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { .. }),
                "{case}: {:?}",
                state.waiting_for
            );
            if card == "Rent Is Due" {
                // P0 can't tap two creatures any more, so the enchantment is sacrificed.
                assert_eq!(game.zone_of(card), Zone::Graveyard, "{case}");
            }
        }
    }
}
