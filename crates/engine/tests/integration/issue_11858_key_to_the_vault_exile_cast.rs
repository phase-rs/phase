//! Issue #11858: The Key to the Vault never offered the free cast of the card
//! it exiled, and "put the rest" moved only one card to the bottom.
//!
//! The Key to the Vault, verbatim:
//!
//! "Whenever equipped creature deals combat damage to a player, look at that
//! many cards from the top of your library. You may exile a nonland card from
//! among them. Put the rest on the bottom of your library in a random order.
//! You may cast the exiled card without paying its mana cost."
//!
//! CR 701.20e + CR 608.2c: "exile <a card> from among them" after a look is
//! the look's own kept selection, so only the picked card is exiled, every
//! other looked-at card is "the rest", and "the exiled card" is the picked
//! card. The same mechanism covers the class: Keldon Flamesage, Djeru and
//! Hazoret, Feral Encounter, Ancestral Knowledge, Thoughtpicker Witch and Make
//! Your Own Luck are driven below through their real production entry points.

use std::collections::HashSet;

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{CastingPermission, Duration, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const KEY_TO_THE_VAULT: &str = "Whenever equipped creature deals combat damage to a player, look at that many cards from the top of your library. You may exile a nonland card from among them. Put the rest on the bottom of your library in a random order. You may cast the exiled card without paying its mana cost.\nEquip {2}{U}";
const KELDON_FLAMESAGE: &str = "Enlist\nWhenever this creature attacks, look at the top X cards of your library, where X is this creature's power. You may exile an instant or sorcery card with mana value X or less from among them. Put the rest on the bottom of your library in a random order. You may cast the exiled card without paying its mana cost.";
const DJERU_AND_HAZORET: &str = "As long as you have one or fewer cards in hand, Djeru and Hazoret has vigilance and haste.\nWhenever Djeru and Hazoret attacks, look at the top six cards of your library. You may exile a legendary creature card from among them. Put the rest on the bottom of your library in a random order. Until end of turn, you may cast the exiled card without paying its mana cost.";
const FERAL_ENCOUNTER: &str = "Look at the top five cards of your library. You may exile a creature card from among them. Put the rest on the bottom of your library in a random order. You may cast the exiled card this turn. At the beginning of the next combat phase this turn, target creature you control deals damage equal to its power to up to one target creature you don't control.";
const ANCESTRAL_KNOWLEDGE: &str = "Cumulative upkeep {1} (At the beginning of your upkeep, put an age counter on this permanent, then sacrifice it unless you pay its upkeep cost for each age counter on it.)\nWhen this enchantment enters, look at the top ten cards of your library, then exile any number of them and put the rest back on top of your library in any order.\nWhen this enchantment leaves the battlefield, shuffle your library.";
const THOUGHTPICKER_WITCH: &str =
    "{1}, Sacrifice a creature: Look at the top two cards of target opponent's library, then exile one of them.";
const MAKE_YOUR_OWN_LUCK: &str = "Look at the top three cards of your library. You may exile a nonland card from among them. If you do, it becomes plotted. Put the rest into your hand. (You may cast it as a sorcery on a later turn without paying its mana cost.)";
const DIVINATION: &str = "Draw two cards.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const CANCEL: &str = "Counter target spell.";

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&mana_type| ManaUnit::new(mana_type, ObjectId(0), false, vec![]))
        .collect()
}

/// Stage `names_top_first` as basic lands on top of `player`'s library.
fn lands_on_top(scenario: &mut GameScenario, player: PlayerId, names_top_first: &[&str]) {
    for name in names_top_first.iter().rev() {
        scenario.add_land_to_library_top(player, name);
    }
}

fn divination_on_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Divination", false)
        .from_oracle_text(DIVINATION)
        .with_mana_cost(cost(2, &[ManaCostShard::Blue]))
        .id()
}

fn craw_wurm_on_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Craw Wurm", 6, 4)
        .with_mana_cost(cost(4, &[ManaCostShard::Green, ManaCostShard::Green]))
        .id()
}

fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().players[player.0 as usize]
        .library
        .iter()
        .copied()
        .collect()
}

fn named(runner: &GameRunner, name: &str) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .iter()
        .filter(|(_, object)| object.name == name)
        .map(|(id, _)| *id)
        .collect()
}

fn set(ids: &[ObjectId]) -> HashSet<ObjectId> {
    ids.iter().copied().collect()
}

fn objects_with_permissions(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .iter()
        .filter(|(_, object)| !object.casting_permissions.is_empty())
        .map(|(id, _)| *id)
        .collect()
}

/// How the driver answers the prompts the resolution raises.
#[derive(Clone, Copy)]
struct Answers<'a> {
    /// The Dig choice selection ("exile … from among them").
    pick: &'a [ObjectId],
    /// The answer to the "you may cast/play the exiled card" offer.
    cast: CastChoice,
    /// What to do at a spell's target prompt.
    target_prompt: TargetPrompt,
}

/// How the driver handles a spell's target prompt.
#[derive(Clone, Copy)]
enum TargetPrompt {
    /// Stop driving and leave the prompt pending.
    Stop,
    /// Answer it with P1.
    Answer,
}

/// What the resolution showed on its way.
#[derive(Default)]
struct Seen {
    dig_selectable: Option<Vec<ObjectId>>,
    dig_up_to: Option<bool>,
    /// `(waiting_for, stack size)` right after the Dig choice was answered.
    after_dig: Option<(WaitingFor, usize)>,
    /// `decision_subject_id` of every "you may" offer.
    offers: Vec<Option<ObjectId>>,
    /// The controller's library when the first offer was raised.
    library_at_offer: Option<Vec<ObjectId>>,
    rest_split: Option<(PlayerId, usize, usize)>,
    rest_split_answer: Vec<ObjectId>,
}

/// Drive the resolution through its prompts until the stack is empty after the
/// Dig choice was answered (or a target prompt is reached with
/// `TargetPrompt::Stop`).
fn drive(runner: &mut GameRunner, answers: Answers<'_>) -> Seen {
    let mut seen = Seen::default();
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice {
                selectable_cards,
                up_to,
                ..
            } => {
                seen.dig_selectable = Some(selectable_cards);
                seen.dig_up_to = Some(up_to);
                runner
                    .act(GameAction::SelectCards {
                        cards: answers.pick.to_vec(),
                    })
                    .expect("answering the Dig choice");
                seen.after_dig = Some((
                    runner.state().waiting_for.clone(),
                    runner.state().stack.len(),
                ));
            }
            WaitingFor::OptionalEffectChoice {
                decision_subject_id,
                ..
            } => {
                if seen.offers.is_empty() {
                    seen.library_at_offer = Some(library(runner, P0));
                }
                seen.offers.push(decision_subject_id);
                runner
                    .act(GameAction::DecideOptionalEffect {
                        accept: match answers.cast {
                            CastChoice::Cast => true,
                            CastChoice::Decline => false,
                        },
                    })
                    .expect("answering the optional offer");
            }
            WaitingFor::DigRestSplitChoice {
                player,
                cards,
                top_count,
                bottom_count,
                ..
            } => {
                seen.rest_split = Some((player, top_count, bottom_count));
                seen.rest_split_answer = cards.clone();
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("arranging the rest pile");
            }
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                match answers.target_prompt {
                    TargetPrompt::Stop => return seen,
                    TargetPrompt::Answer => {
                        runner
                            .act(GameAction::ChooseTarget {
                                target: Some(TargetRef::Player(P1)),
                            })
                            .expect("choosing P1");
                    }
                }
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. }
                if runner.state().stack.is_empty() && seen.dig_selectable.is_some() =>
            {
                return seen;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!(
        "the resolution did not settle: {:?}",
        runner.state().waiting_for
    );
}

struct KeyBoard {
    runner: GameRunner,
    giant: ObjectId,
}

/// Hill Giant (3/3) wears The Key to the Vault. `stage` puts the library up,
/// topmost card staged last.
fn key_board(stage: impl FnOnce(&mut GameScenario)) -> KeyBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let key = scenario
        .add_artifact_from_oracle(P0, "The Key to the Vault", KEY_TO_THE_VAULT)
        .as_legendary()
        .with_subtypes(vec!["Equipment"])
        .id();
    stage(&mut scenario);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), key, giant);
    evaluate_layers(runner.state_mut());
    KeyBoard { runner, giant }
}

/// Attack P1 with `attacker`, then drive the resulting trigger's resolution.
fn attack(runner: &mut GameRunner, attacker: ObjectId, answers: Answers<'_>) -> Seen {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declaring the attacker");
    drive(runner, answers)
}

/// The Key's standard board: Divination, Plains, Island on top (the three cards
/// a 3-damage hit looks at), then Swamp, Forest, Mountain.
fn key_standard_board() -> (KeyBoard, ObjectId) {
    let mut divination = None;
    let board = key_board(|scenario| {
        lands_on_top(scenario, P0, &["Swamp", "Forest", "Mountain"]);
        lands_on_top(scenario, P0, &["Plains", "Island"]);
        divination = Some(divination_on_top(scenario));
    });
    (board, divination.expect("Divination staged"))
}

/// A1 — CR 701.20e + CR 608.2c + CR 608.2g: exiling Divination from among the
/// looked-at cards offers its free cast during resolution; the two other
/// looked-at cards go to the bottom, and the cast resolves (draws two).
#[test]
fn key_exiles_the_picked_card_offers_its_free_cast_and_bottoms_the_rest() {
    let (mut board, divination) = key_standard_board();
    let giant = board.giant;
    let seen = attack(
        &mut board.runner,
        giant,
        Answers {
            pick: &[divination],
            cast: CastChoice::Cast,
            target_prompt: TargetPrompt::Answer,
        },
    );
    let runner = &board.runner;
    let [plains] = named(runner, "Plains")[..] else {
        panic!("one Plains")
    };
    let [island] = named(runner, "Island")[..] else {
        panic!("one Island")
    };
    let [swamp] = named(runner, "Swamp")[..] else {
        panic!("one Swamp")
    };
    let [forest] = named(runner, "Forest")[..] else {
        panic!("one Forest")
    };
    let [mountain] = named(runner, "Mountain")[..] else {
        panic!("one Mountain")
    };

    assert_eq!(seen.dig_selectable, Some(vec![divination]));
    assert_eq!(
        seen.offers,
        vec![Some(divination)],
        "reach guard: one cast offer, for Divination"
    );
    let at_offer = seen.library_at_offer.expect("library at the offer");
    assert_eq!(at_offer[..3], [swamp, forest, mountain]);
    assert_eq!(set(&at_offer[3..]), set(&[plains, island]));

    let state = runner.state();
    assert_eq!(runner.life(P1), 17, "the 3-damage hit connected");
    assert_eq!(state.objects[&divination].zone, Zone::Graveyard);
    let hand = set(&state.players[0].hand.iter().copied().collect::<Vec<_>>());
    assert!(
        hand.contains(&swamp) && hand.contains(&forest),
        "Divination drew the two cards below the looked-at window, hand = {hand:?}"
    );
    let library = library(runner, P0);
    assert_eq!(library.len(), 3);
    assert_eq!(library[0], mountain);
    assert_eq!(set(&library[1..]), set(&[plains, island]));
    assert!(state.stack.is_empty());
}

/// A2 — CR 608.2c + CR 609.3: declining the exile leaves no exiled card, so no
/// cast is offered, and all three looked-at cards are "the rest".
#[test]
fn key_declining_the_exile_offers_no_cast_and_bottoms_all_looked_at_cards() {
    let (mut board, divination) = key_standard_board();
    let giant = board.giant;
    let seen = attack(
        &mut board.runner,
        giant,
        Answers {
            pick: &[],
            cast: CastChoice::Cast,
            target_prompt: TargetPrompt::Answer,
        },
    );
    let runner = &board.runner;
    let [plains] = named(runner, "Plains")[..] else {
        panic!("one Plains")
    };
    let [island] = named(runner, "Island")[..] else {
        panic!("one Island")
    };

    assert_eq!(
        seen.dig_selectable,
        Some(vec![divination]),
        "reach guard: the exile could have been taken"
    );
    let (after_dig, stack_len) = seen.after_dig.expect("the Dig choice was answered");
    assert!(
        matches!(after_dig, WaitingFor::Priority { .. }) && stack_len == 0,
        "the trigger finished with the Dig choice, got {after_dig:?} with stack {stack_len}"
    );
    assert!(
        seen.offers.is_empty(),
        "no cast is offered: {:?}",
        seen.offers
    );
    let library = library(runner, P0);
    assert_eq!(library.len(), 6);
    assert_eq!(set(&library[3..]), set(&[divination, plains, island]));
    assert_eq!(runner.state().objects[&divination].zone, Zone::Library);
}

/// A3 — CR 608.2c (Nahiri's Warcrafting ruling: "If you don't play the card,
/// it will remain exiled."): declining the cast leaves the card in exile.
#[test]
fn key_declining_the_cast_leaves_the_card_in_exile() {
    let (mut board, divination) = key_standard_board();
    let giant = board.giant;
    let seen = attack(
        &mut board.runner,
        giant,
        Answers {
            pick: &[divination],
            cast: CastChoice::Decline,
            target_prompt: TargetPrompt::Answer,
        },
    );
    assert_eq!(
        seen.offers,
        vec![Some(divination)],
        "reach guard: the offer"
    );
    let state = board.runner.state();
    assert_eq!(state.objects[&divination].zone, Zone::Exile);
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

/// A4 — CR 701.20e: with two nonland cards looked at, only the chosen one is
/// exiled; the other and the land are the rest.
#[test]
fn key_exiles_only_the_chosen_card_when_two_qualify() {
    let mut staged = None;
    let mut board = key_board(|scenario| {
        lands_on_top(scenario, P0, &["Swamp", "Forest", "Mountain"]);
        lands_on_top(scenario, P0, &["Island"]);
        let craw = craw_wurm_on_top(scenario);
        let divination = divination_on_top(scenario);
        staged = Some((divination, craw));
    });
    let (divination, craw) = staged.expect("cards staged");
    let giant = board.giant;
    let seen = attack(
        &mut board.runner,
        giant,
        Answers {
            pick: &[craw],
            cast: CastChoice::Decline,
            target_prompt: TargetPrompt::Answer,
        },
    );
    let runner = &board.runner;
    let [island] = named(runner, "Island")[..] else {
        panic!("one Island")
    };
    assert_eq!(
        set(&seen.dig_selectable.expect("the Dig choice was raised")),
        set(&[divination, craw]),
        "both nonland cards are selectable; the land is not"
    );
    assert_eq!(seen.offers, vec![Some(craw)]);
    let exile: Vec<ObjectId> = runner.state().exile.iter().copied().collect();
    assert_eq!(exile, vec![craw]);
    let library = library(runner, P0);
    assert_eq!(library.len(), 5);
    assert_eq!(set(&library[3..]), set(&[divination, island]));
}

/// A5 — CR 609.3: with no nonland card among the looked-at cards, nothing can
/// be exiled, no cast is offered, and the three lands go to the bottom.
#[test]
fn key_with_no_nonland_card_looked_at_offers_no_cast() {
    let mut divination = None;
    let mut board = key_board(|scenario| {
        lands_on_top(scenario, P0, &["Forest", "Mountain"]);
        divination = Some(divination_on_top(scenario));
        lands_on_top(scenario, P0, &["Plains", "Island", "Swamp"]);
    });
    let divination = divination.expect("Divination staged");
    let giant = board.giant;
    let seen = attack(
        &mut board.runner,
        giant,
        Answers {
            pick: &[],
            cast: CastChoice::Cast,
            target_prompt: TargetPrompt::Answer,
        },
    );
    let runner = &board.runner;
    let lands: Vec<ObjectId> = ["Plains", "Island", "Swamp"]
        .iter()
        .flat_map(|name| named(runner, name))
        .collect();
    assert_eq!(seen.dig_selectable, Some(vec![]));
    let (after_dig, stack_len) = seen.after_dig.expect("the Dig choice was answered");
    assert!(matches!(after_dig, WaitingFor::Priority { .. }) && stack_len == 0);
    assert!(seen.offers.is_empty());
    let library = library(runner, P0);
    assert_eq!(library[0], divination);
    assert_eq!(set(&library[3..]), set(&lands));
}

/// B1 — CR 202.3 + CR 107.3i: Keldon Flamesage (power 2) looks at two cards;
/// only the instant with mana value 2 or less is selectable, and its free cast
/// reaches targeting.
#[test]
fn keldon_flamesage_where_x_filter_selects_and_casts_the_cheap_instant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let keldon = scenario
        .add_creature(P0, "Keldon Flamesage", 2, 3)
        .with_subtypes(vec!["Human", "Shaman"])
        .from_oracle_text_with_keywords(&["Enlist"], KELDON_FLAMESAGE)
        .id();
    lands_on_top(&mut scenario, P0, &["Plains", "Swamp", "Forest"]);
    let cancel = scenario
        .add_spell_to_library_top(P0, "Cancel", true)
        .from_oracle_text(CANCEL)
        .with_mana_cost(cost(1, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id();
    let bolt = scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .from_oracle_text(LIGHTNING_BOLT)
        .with_mana_cost(cost(0, &[ManaCostShard::Red]))
        .id();
    let mut runner = scenario.build();
    let seen = attack(
        &mut runner,
        keldon,
        Answers {
            pick: &[bolt],
            cast: CastChoice::Cast,
            target_prompt: TargetPrompt::Stop,
        },
    );
    assert_eq!(
        seen.dig_selectable,
        Some(vec![bolt]),
        "Cancel (mana value 3) is looked at but not selectable"
    );
    assert_eq!(runner.state().objects[&cancel].zone, Zone::Library);
    assert_eq!(seen.offers, vec![Some(bolt)]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "the free Lightning Bolt reaches its target prompt, got {:?}",
        runner.state().waiting_for
    );
}

/// C1 — CR 401.4 + CR 701.20e: Ancestral Knowledge exiles any number of the
/// ten looked-at cards and puts the rest back on top in any order — the
/// all-top split of the remainder, arranged by its controller.
#[test]
fn ancestral_knowledge_exiles_the_picks_and_puts_the_rest_back_on_top() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ancestral = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Ancestral Knowledge", ANCESTRAL_KNOWLEDGE)
        .with_mana_cost(cost(1, &[ManaCostShard::Blue]))
        .id();
    lands_on_top(&mut scenario, P0, &["Swamp", "Forest"]);
    lands_on_top(
        &mut scenario,
        P0,
        &[
            "Plains", "Island", "Swamp", "Forest", "Mountain", "Plains", "Island", "Swamp",
        ],
    );
    let craw = craw_wurm_on_top(&mut scenario);
    let divination = divination_on_top(&mut scenario);
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue, ManaType::Blue]));
    let mut runner = scenario.build();
    let below_window: Vec<ObjectId> = library(&runner, P0)[10..].to_vec();
    runner.cast(ancestral).commit();
    let seen = drive(
        &mut runner,
        Answers {
            pick: &[divination, craw],
            cast: CastChoice::Cast,
            target_prompt: TargetPrompt::Answer,
        },
    );
    assert_eq!(seen.dig_up_to, Some(true), "reach guard: \"any number\"");
    let state = runner.state();
    assert_eq!(state.objects[&divination].zone, Zone::Exile);
    assert_eq!(state.objects[&craw].zone, Zone::Exile);
    assert_eq!(
        seen.rest_split,
        Some((P0, 8, 0)),
        "the eight others all go back on top, arranged by the controller"
    );
    let library = library(&runner, P0);
    assert_eq!(library[..8], seen.rest_split_answer[..]);
    assert_eq!(library[8..], below_window[..]);
}

/// C2 — CR 608.2c: Djeru and Hazoret's exiled legendary creature card may be
/// cast for free until end of turn; declining the exile grants nothing.
#[test]
fn djeru_and_hazoret_grants_the_free_cast_only_to_the_exiled_card() {
    for take in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let djeru = scenario
            .add_creature(P0, "Djeru and Hazoret", 5, 4)
            .as_legendary()
            .with_subtypes(vec!["Human", "God"])
            .from_oracle_text(DJERU_AND_HAZORET)
            .id();
        lands_on_top(&mut scenario, P0, &["Swamp", "Forest", "Mountain"]);
        craw_wurm_on_top(&mut scenario);
        let library_djeru = scenario
            .add_creature_to_library_top(P0, "Djeru and Hazoret", 5, 4)
            .as_legendary()
            .with_subtypes(vec!["Human", "God"])
            .from_oracle_text(DJERU_AND_HAZORET)
            .id();
        lands_on_top(&mut scenario, P0, &["Plains", "Island"]);
        let mut runner = scenario.build();
        let looked_at: Vec<ObjectId> = library(&runner, P0)[..6].to_vec();
        let mountain = library(&runner, P0)[6];
        let pick: &[ObjectId] = if take { &[library_djeru] } else { &[] };
        let seen = attack(
            &mut runner,
            djeru,
            Answers {
                pick,
                cast: CastChoice::Cast,
                target_prompt: TargetPrompt::Answer,
            },
        );
        assert_eq!(
            seen.dig_selectable,
            Some(vec![library_djeru]),
            "reach guard: the legendary creature card is selectable"
        );
        let state = runner.state();
        assert!(state.stack.is_empty());
        let library = library(&runner, P0);
        assert_eq!(library[0], mountain);
        if take {
            assert_eq!(state.objects[&library_djeru].zone, Zone::Exile);
            let permissions = &state.objects[&library_djeru].casting_permissions;
            assert!(
                matches!(
                    permissions.as_slice(),
                    [CastingPermission::ExileWithAltCost { cost, .. }] if cost.mana_value() == 0
                ),
                "exactly one free-cast permission, got {permissions:?}"
            );
            assert_eq!(objects_with_permissions(&runner), vec![library_djeru]);
            let rest: Vec<ObjectId> = looked_at
                .iter()
                .copied()
                .filter(|id| *id != library_djeru)
                .collect();
            assert_eq!(set(&library[1..]), set(&rest));
        } else {
            assert!(
                objects_with_permissions(&runner).is_empty(),
                "declining the exile grants no permission (not even to the attacker)"
            );
            assert_eq!(set(&library[1..]), set(&looked_at));
        }
    }
}

/// C3 — CR 608.2c: Feral Encounter's "you may cast the exiled card this turn"
/// is granted only to the card exiled from among the looked-at cards.
#[test]
fn feral_encounter_grants_the_permission_only_to_the_exiled_card() {
    for take in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let feral = scenario
            .add_spell_to_hand_from_oracle(P0, "Feral Encounter", false, FERAL_ENCOUNTER)
            .with_mana_cost(cost(0, &[ManaCostShard::Green, ManaCostShard::Green]))
            .id();
        lands_on_top(&mut scenario, P0, &["Swamp", "Forest"]);
        craw_wurm_on_top(&mut scenario);
        lands_on_top(&mut scenario, P0, &["Island"]);
        let bears = scenario
            .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
            .with_mana_cost(cost(1, &[ManaCostShard::Green]))
            .id();
        lands_on_top(&mut scenario, P0, &["Plains"]);
        scenario.with_mana_pool(P0, mana(&[ManaType::Green, ManaType::Green]));
        let mut runner = scenario.build();
        runner.cast(feral).commit();
        let pick: &[ObjectId] = if take { &[bears] } else { &[] };
        let seen = drive(
            &mut runner,
            Answers {
                pick,
                cast: CastChoice::Cast,
                target_prompt: TargetPrompt::Answer,
            },
        );
        assert!(
            seen.dig_selectable
                .as_ref()
                .is_some_and(|selectable| selectable.contains(&bears)),
            "reach guard: Grizzly Bears is selectable"
        );
        if take {
            let permissions = &runner.state().objects[&bears].casting_permissions;
            assert!(
                permissions.iter().any(|permission| matches!(
                    permission,
                    CastingPermission::PlayFromExile {
                        duration: Duration::UntilEndOfTurn,
                        ..
                    }
                )),
                "the exiled Grizzly Bears may be cast this turn, got {permissions:?}"
            );
            assert_eq!(objects_with_permissions(&runner), vec![bears]);
        } else {
            assert!(objects_with_permissions(&runner).is_empty());
        }
    }
}

/// D1 — CR 701.20e + CR 608.2c: Thoughtpicker Witch must exile one of the two
/// looked-at cards; the other stays where it was.
#[test]
fn thoughtpicker_witch_exiles_one_and_leaves_the_other_on_top() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let witch = scenario
        .add_creature(P0, "Thoughtpicker Witch", 1, 1)
        .with_subtypes(vec!["Human", "Wizard"])
        .from_oracle_text(THOUGHTPICKER_WITCH)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    lands_on_top(&mut scenario, P1, &["Plains", "Island", "Swamp"]);
    scenario.with_mana_pool(P0, mana(&[ManaType::Black]));
    let mut runner = scenario.build();
    let p1_library = library(&runner, P1);
    let (plains, island) = (p1_library[0], p1_library[1]);
    runner
        .act(GameAction::ActivateAbility {
            source_id: witch,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating Thoughtpicker Witch");
    let mut dig = None;
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("targeting the opponent");
            }
            WaitingFor::PayCost { .. } => {
                runner
                    .act(GameAction::SelectCards { cards: vec![bears] })
                    .expect("sacrificing Grizzly Bears");
            }
            WaitingFor::DigChoice {
                keep_count,
                up_to,
                selectable_cards,
                ..
            } => {
                dig = Some((keep_count, up_to, selectable_cards));
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![plains],
                    })
                    .expect("exiling Plains");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() && dig.is_some() => {
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    let (keep_count, up_to, selectable) = dig.expect("the Dig choice was raised");
    assert_eq!((keep_count, up_to), (1, false), "the exile is mandatory");
    assert_eq!(set(&selectable), set(&[plains, island]));
    assert_eq!(runner.state().objects[&plains].zone, Zone::Exile);
    let p1_library = library(&runner, P1);
    assert_eq!(p1_library[0], island, "the other card stays on top");
    assert_eq!(p1_library.len(), 2);
}

/// Make Your Own Luck with Divination, Plains, Island looked at, then Swamp
/// and Forest.
fn make_your_own_luck(pick_divination: bool) -> (GameRunner, Seen, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Make Your Own Luck", false, MAKE_YOUR_OWN_LUCK)
        .with_mana_cost(cost(3, &[ManaCostShard::Green, ManaCostShard::Blue]))
        .id();
    lands_on_top(&mut scenario, P0, &["Plains", "Island", "Swamp", "Forest"]);
    let divination = divination_on_top(&mut scenario);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Green,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
        ]),
    );
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    let pick: &[ObjectId] = if pick_divination { &[divination] } else { &[] };
    let seen = drive(
        &mut runner,
        Answers {
            pick,
            cast: CastChoice::Cast,
            target_prompt: TargetPrompt::Answer,
        },
    );
    (runner, seen, divination)
}

/// E1 — CR 702.170c + CR 608.2c: the exiled card becomes plotted and stays in
/// exile; the rest go to hand (Make Your Own Luck ruling).
#[test]
fn make_your_own_luck_plots_the_exiled_card_and_puts_the_rest_into_hand() {
    let (runner, seen, divination) = make_your_own_luck(true);
    assert_eq!(
        seen.dig_selectable,
        Some(vec![divination]),
        "reach guard: Divination is the only nonland card"
    );
    let state = runner.state();
    let [plains] = named(&runner, "Plains")[..] else {
        panic!("one Plains")
    };
    let [island] = named(&runner, "Island")[..] else {
        panic!("one Island")
    };
    let [swamp] = named(&runner, "Swamp")[..] else {
        panic!("one Swamp")
    };
    let [forest] = named(&runner, "Forest")[..] else {
        panic!("one Forest")
    };
    assert_eq!(state.objects[&divination].zone, Zone::Exile);
    assert!(
        state.objects[&divination]
            .casting_permissions
            .iter()
            .any(|permission| matches!(permission, CastingPermission::Plotted { .. })),
        "Divination is plotted"
    );
    let hand = set(&state.players[0].hand.iter().copied().collect::<Vec<_>>());
    assert_eq!(
        hand,
        set(&[plains, island]),
        "the plotted card is not in hand"
    );
    assert_eq!(library(&runner, P0), vec![swamp, forest]);
}

/// E2 — CR 608.2c + CR 609.3: declining the exile plots nothing; all three
/// looked-at cards are the rest and go to hand.
#[test]
fn make_your_own_luck_declining_the_exile_puts_all_three_into_hand() {
    let (runner, seen, divination) = make_your_own_luck(false);
    assert_eq!(seen.dig_selectable, Some(vec![divination]));
    let state = runner.state();
    let [plains] = named(&runner, "Plains")[..] else {
        panic!("one Plains")
    };
    let [island] = named(&runner, "Island")[..] else {
        panic!("one Island")
    };
    let hand = set(&state.players[0].hand.iter().copied().collect::<Vec<_>>());
    assert_eq!(hand, set(&[divination, plains, island]));
    assert!(state.exile.is_empty());
    assert!(objects_with_permissions(&runner).is_empty());
}
