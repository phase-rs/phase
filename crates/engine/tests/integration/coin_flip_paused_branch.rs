//! CR 608.2c: a coin-flip run whose branch waits for a player goes on afterwards.
//!
//! "Flip X coins. For each flip you win, ..." is one instruction. When the branch
//! of one flip opens a prompt, the branches of the other flips, the rewards of an
//! until-loss run, and the instructions after the run are still owed, in order.
//! Each test saves and reloads the game at every prompt, because the owed work
//! lives on the resolution stack.

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, CoinFlipRun, Effect, EffectKind, PtValue, QuantityExpr,
    TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, RandomDraw, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::{PendingCoinFlipKind, ResolutionFrame, ResolutionStateWire};
use engine::types::zones::Zone;
use rand::Rng;

use crate::support::shared_card_db;

const W: bool = true;
const L: bool = false;

/// `amount` mana for `player`: `colored`, and the rest colorless.
fn add_mana(scenario: &mut GameScenario, player: PlayerId, colored: &[ManaType], amount: usize) {
    let mana = colored
        .iter()
        .copied()
        .chain(std::iter::repeat(ManaType::Colorless))
        .take(amount)
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(player, mana);
}

/// Pin the next coins to `coins`.
fn pin(runner: &mut GameRunner, coins: &[bool]) {
    let seed = (0..200_000)
        .find(|&seed| {
            let mut rng = GameRng::seed_from_u64(seed);
            coins
                .iter()
                .all(|&won| rng.draw(RandomDraw::Outcome).random_bool(0.5) == won)
        })
        .expect("a seed produces the pinned coins");
    let state = runner.state_mut();
    state.rng_seed = seed;
    state.rng = GameRng::seed_from_u64(seed);
}

/// Save the game through the resolution wire and load it again.
fn reload(runner: &mut GameRunner) {
    runner.state_mut().capture_rng_word_pos();
    let wire = serde_json::to_value(ResolutionStateWire::from_game_state(runner.state().clone()))
        .expect("the paused run serializes");
    let restored: ResolutionStateWire =
        serde_json::from_value(wire).expect("the paused run restores");
    *runner.state_mut() = restored.into_game_state();
    runner.state_mut().rehydrate_rng();
}

/// One answered prompt, with what had been published before it opened.
#[derive(Debug, PartialEq, Eq)]
struct Pause {
    prompt: Prompt,
    flips: usize,
    life: i32,
    hand: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Prompt {
    Keep(usize),
    Optional,
    Replacement,
    CreatureType,
}

struct Drive {
    pauses: Vec<Pause>,
    flips: Vec<bool>,
    events: Vec<GameEvent>,
}

/// Resolve the stack, reloading at each prompt: keep the first coin of each flip,
/// accept optional instructions, decline replacements, choose the creature type Sheep.
fn drive(runner: &mut GameRunner) -> Drive {
    drive_answering(runner, 1)
}

/// [`drive`], answering each replacement with option `replacement`.
fn drive_answering(runner: &mut GameRunner, replacement: usize) -> Drive {
    let mut drive = Drive {
        pauses: Vec::new(),
        flips: Vec::new(),
        events: Vec::new(),
    };
    for _ in 0..100 {
        let (prompt, action) = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert!(runner.state().resolution_stack.is_empty());
                return drive;
            }
            WaitingFor::Priority { .. } => (None, GameAction::PassPriority),
            WaitingFor::CoinFlipKeepChoice { sets, .. } => (
                Some(Prompt::Keep(sets.len())),
                GameAction::SelectCoinFlips {
                    keep_indices: vec![0; sets.len()],
                },
            ),
            WaitingFor::OptionalEffectChoice { .. } => (
                Some(Prompt::Optional),
                GameAction::DecideOptionalEffect { accept: true },
            ),
            WaitingFor::ReplacementChoice { .. } => (
                Some(Prompt::Replacement),
                GameAction::ChooseReplacement { index: replacement },
            ),
            WaitingFor::NamedChoice { options, .. } => {
                assert!(options.iter().any(|option| option == "Sheep"));
                (
                    Some(Prompt::CreatureType),
                    GameAction::ChooseOption {
                        choice: "Sheep".to_string(),
                    },
                )
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        if let Some(prompt) = prompt {
            drive.pauses.push(Pause {
                prompt,
                flips: drive.flips.len(),
                life: runner.life(P0),
                hand: runner.state().players[0].hand.len(),
            });
            reload(runner);
        }
        let events = runner.act(action).expect("the action is legal").events;
        drive
            .flips
            .extend(events.iter().filter_map(|event| match event {
                GameEvent::CoinFlipped { won, .. } => Some(*won),
                _ => None,
            }));
        drive.events.extend(events);
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

/// How often the run of `source` reported that it finished.
fn finished_runs(drive: &Drive, source: ObjectId) -> usize {
    drive
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved { kind: EffectKind::FlipCoins, source_id, .. }
                    if *source_id == source
            )
        })
        .count()
}

fn tokens(runner: &GameRunner, name: &str) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].is_token && state.objects[id].name == name)
        .count()
}

/// Flock of Rabid Sheep, X = 3, three won flips, with Moonlit Meditation ("The first
/// time you would create one or more tokens each turn, you may instead create that many
/// tokens that are copies of enchanted permanent."). The Sheep are created together, so
/// Moonlit asks once; declined, all three Sheep are made. With Krark's Thumb the keep choice for
/// all three pairs comes first.
#[test]
fn a_replacement_prompt_in_the_first_branch_keeps_the_other_flips() {
    let db = shared_card_db().expect("printed integration card database");
    for thumb in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..5 {
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        }
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        // The Bears are its only legal host until Krark's Thumb arrives.
        let moonlit = scenario.add_real_card(P0, "Moonlit Meditation", Zone::Battlefield, db);
        if thumb {
            scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
        }
        let flock = scenario.add_real_card(P0, "Flock of Rabid Sheep", Zone::Hand, db);
        let mut runner = scenario.build();
        assert_eq!(runner.state().objects[&bears].attachments, [moonlit]);
        drop(runner.cast(flock).x(3).commit());
        pin(
            &mut runner,
            if thumb {
                &[W, L, W, L, W, L]
            } else {
                &[W, W, W]
            },
        );

        let drive = drive(&mut runner);

        let prompts: Vec<_> = drive
            .pauses
            .iter()
            .map(|pause| (&pause.prompt, pause.flips))
            .collect();
        let expected: &[(&Prompt, usize)] = if thumb {
            &[(&Prompt::Keep(3), 0), (&Prompt::Replacement, 3)]
        } else {
            &[(&Prompt::Replacement, 3)]
        };
        assert_eq!(
            prompts, expected,
            "thumb={thumb}: every flip is published before the first branch"
        );
        assert_eq!(drive.flips, [W, W, W], "thumb={thumb}");
        assert_eq!(tokens(&runner, "Rabid Sheep"), 3, "thumb={thumb}");
        assert_eq!(finished_runs(&drive, flock), 1, "thumb={thumb}");
    }
}

/// P0 casts Mystic Reflection ("Choose target nonlegendary creature. The next time one or
/// more creatures or planeswalkers enter this turn, they enter as copies of the chosen
/// creature.") on their Metallic Mimic ("As this creature enters, choose a creature type.
/// ... Each other creature you control of the chosen type enters with an additional +1/+1
/// counter on it."), then flips three coins with `spell` and wins them all. Returns the
/// prompts and each token with its +1/+1 counters.
fn tokens_after_mystic_reflection(
    spell: impl FnOnce(&mut GameScenario) -> ObjectId,
    x: Option<u32>,
) -> (Drive, Vec<(String, u32)>, ObjectId) {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    for _ in 0..6 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mimic = scenario.add_real_card(P0, "Metallic Mimic", Zone::Battlefield, db);
    let mystic = scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, db);
    let spell = spell(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    runner.cast(mystic).target_object(mimic).resolve();
    let cast = runner.cast(spell);
    drop(match x {
        Some(x) => cast.x(x).commit(),
        None => cast.commit(),
    });
    pin(&mut runner, &[W, W, W]);

    let drive = drive(&mut runner);

    let state = runner.state();
    let made = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.is_token)
        .map(|object| {
            let counters = object
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1);
            (object.name.clone(), counters.copied().unwrap_or(0))
        })
        .collect();
    (drive, made, spell)
}

/// CR 608.2c: "For each flip you win, create a 2/2 green Sheep" is one instruction, so
/// all three Sheep of Flock of Rabid Sheep enter at once and Mystic Reflection covers
/// them all. Each asks for its own creature type.
///
/// The +1/+1 counters are not checked: the token batch enters tokens that ask as they enter
/// one after another, so a later Mimic gets counters from the earlier ones. It does so for
/// any spell that creates several tokens, with or without coins.
#[test]
fn mystic_reflection_covers_every_token_of_a_run() {
    let db = shared_card_db().expect("printed integration card database");
    let (drive, made, flock) = tokens_after_mystic_reflection(
        |scenario| scenario.add_real_card(P0, "Flock of Rabid Sheep", Zone::Hand, db),
        Some(3),
    );
    let prompts: Vec<_> = drive.pauses.iter().map(|pause| &pause.prompt).collect();
    assert_eq!(prompts, [&Prompt::CreatureType; 3]);
    assert_eq!(drive.flips, [W, W, W]);
    let names: Vec<_> = made.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["Metallic Mimic"; 3]);
    assert_eq!(finished_runs(&drive, flock), 1);
}

/// "Flip three coins. For each flip you win, create a Sheep token and you gain 1 life." The
/// life gain does not name the token, so each win is followed on its own. The first Sheep
/// enters as a Mimic and asks for its type before it enters (CR 614.12a). The run goes on
/// only once it has entered, so both later Sheep get its counter (CR 608.2c). No printed
/// card has this shape (the nearest is Flock of Rabid Sheep, without the life), so the spell
/// is an effect literal.
#[test]
fn a_token_that_asks_as_it_enters_is_on_the_battlefield_before_the_next_branch() {
    let mut sheep = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Token {
            attack_requirement: None,
            name: "Sheep".to_string(),
            power: PtValue::Fixed(2),
            toughness: PtValue::Fixed(2),
            types: vec!["Creature".to_string(), "Sheep".to_string()],
            colors: vec![ManaColor::Green],
            keywords: Vec::new(),
            tapped: false,
            count: QuantityExpr::Fixed { value: 1 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: Default::default(),
            enters_blocking: None,
            supertypes: Vec::new(),
            static_abilities: Vec::new(),
            enter_with_counters: Vec::new(),
            additional_members: Vec::new(),
        },
    );
    sheep.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    )));
    let (drive, made, spell) = tokens_after_mystic_reflection(
        |scenario| {
            let mut builder = scenario.add_spell_to_hand(P0, "Sheep and Life", true);
            builder.with_ability_definition(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::FlipCoins {
                    flips: CoinFlipRun::Exactly {
                        count: QuantityExpr::Fixed { value: 3 },
                        call: Default::default(),
                    },
                    win_effect: Some(Box::new(sheep)),
                    lose_effect: None,
                    flipper: TargetFilter::Controller,
                },
            ));
            builder.with_mana_cost(ManaCost::zero());
            builder.id()
        },
        None,
    );
    let prompts: Vec<_> = drive.pauses.iter().map(|pause| &pause.prompt).collect();
    assert_eq!(prompts, [&Prompt::CreatureType]);
    let token = |name: &str, counters| (name.to_string(), counters);
    assert_eq!(
        made,
        [
            token("Metallic Mimic", 0),
            token("Sheep Token", 1),
            token("Sheep Token", 1)
        ]
    );
    assert_eq!(finished_runs(&drive, spell), 1);
}

/// Mirror March ("Whenever a nontoken creature you control enters, flip a coin until you
/// lose a flip. For each flip you won, create a token that's a copy of that creature. Those
/// tokens gain haste. Exile them at the beginning of the next end step.") with Moonlit
/// Meditation on Grizzly Bears: Hill Giant enters and P0 wins two flips. "All of the tokens
/// enter the battlefield at the same time" (ruling, 2019-01-25), so one prompt replaces
/// both. The replaced tokens are still "those tokens": they gain haste and are exiled.
#[test]
fn one_replacement_covers_every_token_of_mirror_march() {
    let db = shared_card_db().expect("printed integration card database");
    for (accept, copied) in [(true, "Grizzly Bears"), (false, "Hill Giant")] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        for _ in 0..4 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let moonlit = scenario.add_real_card(P0, "Moonlit Meditation", Zone::Battlefield, db);
        let march = scenario.add_real_card(P0, "Mirror March", Zone::Battlefield, db);
        let giant = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db);
        let mut runner = scenario.build();
        assert_eq!(runner.state().objects[&bears].attachments, [moonlit]);
        drop(runner.cast(giant).commit());
        pin(&mut runner, &[W, W, L]);

        let drive = drive_answering(&mut runner, usize::from(!accept));

        let prompts: Vec<_> = drive.pauses.iter().map(|pause| &pause.prompt).collect();
        assert_eq!(prompts, [&Prompt::Replacement], "accept={accept}");
        assert_eq!(drive.flips, [W, W, L]);
        assert_eq!(finished_runs(&drive, march), 1);
        let state = runner.state();
        let made: Vec<_> = state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects[id].is_token)
            .collect();
        assert_eq!(made.len(), 2, "accept={accept}");
        for id in &made {
            assert_eq!(state.objects[id].name, copied);
            assert!(object_has_effective_keyword_kind(
                state,
                *id,
                KeywordKind::Haste
            ));
        }

        runner.advance_to_end_step();
        runner.advance_until_stack_empty();
        let state = runner.state();
        assert!(made.iter().all(|id| !state.battlefield.contains(id)));
        assert!(state.battlefield.contains(&giant) && state.battlefield.contains(&bears));
    }
}

/// "You may gain `amount` life."
fn may_gain(amount: i32) -> Box<AbilityDefinition> {
    let mut gain = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: amount },
            player: TargetFilter::Controller,
        },
    );
    gain.optional = true;
    Box::new(gain)
}

/// Resolve "flip `flips`; won: `win_effect`; lost: you may gain 10 life; then draw a
/// card" with `coins` pinned, under Krark's Thumb if `thumb`. No printed card asks at each
/// flip of a run and then goes on, so the spell is an effect literal. The nearest is Yusri,
/// Fortune's Flame, which has an instruction for each result and another after them, but
/// none of them asks.
fn resolve_asking_run(
    flips: CoinFlipRun,
    win_effect: Box<AbilityDefinition>,
    thumb: bool,
    coins: &[bool],
) -> (Drive, i32, usize, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for card in ["Card 1", "Card 2", "Card 3"] {
        scenario.add_card_to_library_top(P0, card);
    }
    if thumb {
        let db = shared_card_db().expect("printed integration card database");
        scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
    }
    let mut spell = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::FlipCoins {
            flips,
            win_effect: Some(win_effect),
            lose_effect: Some(may_gain(10)),
            flipper: TargetFilter::Controller,
        },
    );
    spell.sub_ability = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
    )));
    let mut builder = scenario.add_spell_to_hand(P0, "Asking Flips", true);
    builder.with_ability_definition(spell);
    builder.with_mana_cost(ManaCost::zero());
    let spell = builder.id();
    let mut runner = scenario.build();
    drop(runner.cast(spell).commit());
    pin(&mut runner, coins);
    let life = runner.life(P0);
    let hand = runner.state().players[0].hand.len();
    let mut drive = drive(&mut runner);
    for pause in &mut drive.pauses {
        pause.life -= life;
        pause.hand -= hand;
    }
    let drawn = runner.state().players[0].hand.len() - hand;
    (drive, runner.life(P0) - life, drawn, spell)
}

/// Every branch of a counted run asks; each prompt waits for the one before, and "then
/// draw a card" waits for the last.
#[test]
fn every_branch_of_a_counted_run_asks_before_the_rest_of_the_spell() {
    let flips = CoinFlipRun::Exactly {
        count: QuantityExpr::Fixed { value: 3 },
        call: Default::default(),
    };
    let (drive, gained, drawn, spell) = resolve_asking_run(flips, may_gain(1), false, &[W, L, W]);
    let pause = |life| Pause {
        prompt: Prompt::Optional,
        flips: 3,
        life,
        hand: 0,
    };
    assert_eq!(drive.pauses, [pause(0), pause(1), pause(11)]);
    assert_eq!(drive.flips, [W, L, W]);
    assert_eq!((gained, drawn), (12, 1));
    assert_eq!(finished_runs(&drive, spell), 1);
}

/// "Flip a coin until you lose a flip": the lost flip's branch, then one reward per won
/// flip, then the rest of the spell.
#[test]
fn the_rewards_of_an_until_loss_run_follow_its_paused_lose_branch() {
    let (drive, gained, drawn, spell) =
        resolve_asking_run(CoinFlipRun::UntilLoss, may_gain(1), false, &[W, W, L]);
    let pause = |life| Pause {
        prompt: Prompt::Optional,
        flips: 3,
        life,
        hand: 0,
    };
    assert_eq!(drive.pauses, [pause(0), pause(10), pause(11)]);
    assert_eq!(drive.flips, [W, W, L]);
    assert_eq!((gained, drawn), (12, 1));
    assert_eq!(finished_runs(&drive, spell), 1);
}

/// The same two runs under Krark's Thumb: the branches and the rest of the spell are owed
/// from a keep prompt, not from the spell's own resolution. A counted run asks once for
/// all its pairs; an until-loss run asks after each pair.
#[test]
fn asking_branches_after_a_keep_choice_run_before_the_rest_of_the_spell() {
    let counted = CoinFlipRun::Exactly {
        count: QuantityExpr::Fixed { value: 3 },
        call: Default::default(),
    };
    let pause = |prompt, flips, life| Pause {
        prompt,
        flips,
        life,
        hand: 0,
    };
    for (run, coins, pauses, kept) in [
        (
            counted,
            [W, L, L, W, W, L],
            vec![
                pause(Prompt::Keep(3), 0, 0),
                pause(Prompt::Optional, 3, 0),
                pause(Prompt::Optional, 3, 1),
                pause(Prompt::Optional, 3, 11),
            ],
            [W, L, W],
        ),
        (
            CoinFlipRun::UntilLoss,
            [W, L, W, W, L, W],
            vec![
                pause(Prompt::Keep(1), 0, 0),
                pause(Prompt::Keep(1), 1, 0),
                pause(Prompt::Keep(1), 2, 0),
                pause(Prompt::Optional, 3, 0),
                pause(Prompt::Optional, 3, 10),
                pause(Prompt::Optional, 3, 11),
            ],
            [W, W, L],
        ),
    ] {
        let (drive, gained, drawn, spell) = resolve_asking_run(run, may_gain(1), true, &coins);
        assert_eq!(drive.pauses, pauses);
        assert_eq!(drive.flips, kept);
        assert_eq!((gained, drawn), (12, 1));
        assert_eq!(finished_runs(&drive, spell), 1);
    }
}

/// "Flip two coins. For each flip you win, flip two coins. For each of those flips you
/// win, you may gain 1 life. Then draw a card": the inner run of the first branch
/// finishes, pauses included, before the second branch flips. No printed card starts a run
/// of several flips inside a flip's branch; the nearest is Game of Chaos, whose branches ask
/// whether to flip one more coin.
#[test]
fn a_run_inside_a_branch_finishes_before_the_next_branch() {
    let two = || CoinFlipRun::Exactly {
        count: QuantityExpr::Fixed { value: 2 },
        call: Default::default(),
    };
    let inner = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::FlipCoins {
            flips: two(),
            win_effect: Some(may_gain(1)),
            lose_effect: None,
            flipper: TargetFilter::Controller,
        },
    );
    let (drive, gained, drawn, spell) = resolve_asking_run(two(), Box::new(inner), false, &[W; 6]);
    let pause = |flips, life| Pause {
        prompt: Prompt::Optional,
        flips,
        life,
        hand: 0,
    };
    assert_eq!(
        drive.pauses,
        [pause(4, 0), pause(4, 1), pause(6, 2), pause(6, 3)]
    );
    assert_eq!((gained, drawn), (4, 1));
    assert_eq!(finished_runs(&drive, spell), 3);
}

/// A run past the batch cap (2,000 coins) asks once per batch, flips every coin, and
/// never leaves a last batch of one flip. 1,001 pairs would fill the first batch with
/// 1,000 and leave one. The run is Flock of Rabid Sheep's.
#[test]
fn a_run_past_the_batch_cap_asks_once_per_batch() {
    let db = shared_card_db().expect("printed integration card database");
    for (count, batches) in [(1_200, [1_000, 200]), (1_001, [999, 2])] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
        // {X}{G}{G}
        add_mana(&mut scenario, P0, &[ManaType::Green; 2], count + 2);
        let spell = scenario.add_real_card(P0, "Flock of Rabid Sheep", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(spell).x(count as u32).commit());

        for _ in 0..4 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::CoinFlipKeepChoice { .. }
            ) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass");
        }
        assert_eq!(
            runner
                .state()
                .active_coin_flip_frame()
                .map(|frame| frame.kind.clone()),
            Some(PendingCoinFlipKind::Exactly {
                remaining: batches[1] as u32
            })
        );
        let drive = drive(&mut runner);
        assert_eq!(
            drive
                .pauses
                .iter()
                .map(|pause| &pause.prompt)
                .collect::<Vec<_>>(),
            [&Prompt::Keep(batches[0]), &Prompt::Keep(batches[1])]
        );
        assert_eq!(drive.flips.len(), count);
        assert_eq!(finished_runs(&drive, spell), 1);
    }
}

/// A keep answer names exactly one coin of each flip. Any other answer is refused and
/// changes nothing.
#[test]
fn a_keep_answer_must_name_one_coin_of_each_flip() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
    let flock = scenario.add_real_card(P0, "Flock of Rabid Sheep", Zone::Hand, db);
    let mut runner = scenario.build();
    drop(runner.cast(flock).x(2).commit());
    pin(&mut runner, &[W, L, L, W]);
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.act(GameAction::PassPriority).expect("pass");
    }
    let state = |runner: &GameRunner| {
        serde_json::to_value(ResolutionStateWire::from_game_state(runner.state().clone()))
            .expect("the parked run serializes")
    };
    let before = state(&runner);
    for keep_indices in [vec![], vec![0], vec![0, 1, 0], vec![2, 0], vec![0, 2]] {
        assert!(
            runner
                .act(GameAction::SelectCoinFlips {
                    keep_indices: keep_indices.clone()
                })
                .is_err(),
            "{keep_indices:?}"
        );
        assert_eq!(state(&runner), before, "{keep_indices:?}");
    }
    runner
        .act(GameAction::SelectCoinFlips {
            keep_indices: vec![0, 1],
        })
        .expect("one coin of each flip");
    assert_eq!(tokens(&runner, "Rabid Sheep"), 2);
}

/// CR 800.4a: in a three-player game P0 leaves at a prompt inside the first branch of
/// their own run of three won flips, or at the run's keep choice. The rest of the run
/// leaves with them: no frame stays parked, and the two others play on.
#[test]
fn a_run_ends_when_its_controller_leaves_at_a_prompt() {
    let db = shared_card_db().expect("printed integration card database");
    for prompt in [Prompt::CreatureType, Prompt::Replacement, Prompt::Keep(3)] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1, PlayerId(2)] {
            for card in ["Card 1", "Card 2", "Card 3"] {
                scenario.add_card_to_library_top(player, card);
            }
        }
        for land in ["Forest", "Island"] {
            for _ in 0..6 {
                scenario.add_real_card(P0, land, Zone::Battlefield, db);
            }
        }
        let creature = scenario.add_real_card(P0, "Metallic Mimic", Zone::Battlefield, db);
        let mystic = scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, db);
        match prompt {
            Prompt::Replacement => {
                scenario.add_real_card(P0, "Moonlit Meditation", Zone::Battlefield, db);
            }
            Prompt::Keep(_) => {
                scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
            }
            _ => {}
        }
        let flock = scenario.add_real_card(P0, "Flock of Rabid Sheep", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
        if prompt == Prompt::CreatureType {
            runner.cast(mystic).target_object(creature).resolve();
        }
        drop(runner.cast(flock).x(3).commit());
        pin(&mut runner, &[W; 6]);
        while matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner.act(GameAction::PassPriority).expect("a legal pass");
        }
        let reached = match &runner.state().waiting_for {
            WaitingFor::NamedChoice { .. } => Prompt::CreatureType,
            WaitingFor::ReplacementChoice { .. } => Prompt::Replacement,
            WaitingFor::CoinFlipKeepChoice { sets, .. } => Prompt::Keep(sets.len()),
            other => panic!("unexpected prompt: {other:?}"),
        };
        assert_eq!(reached, prompt);
        assert!(
            runner
                .state()
                .resolution_stack
                .iter()
                .any(|frame| { matches!(frame, ResolutionFrame::CoinFlip(_)) }),
            "reach guard: the run is parked at {prompt:?}"
        );
        reload(&mut runner);

        runner
            .act(GameAction::Concede { player_id: P0 })
            .expect("P0 may concede");

        let state = runner.state();
        assert!(
            state.resolution_stack.is_empty(),
            "{prompt:?}: {:?}",
            state.resolution_stack
        );
        assert!(state.resolving_stack_entry.is_none(), "{prompt:?}");
        assert_eq!(
            tokens(&runner, "Rabid Sheep"),
            0,
            "{prompt:?}: no later branch makes a token"
        );
        for _ in 0..4 {
            let WaitingFor::Priority { player } = runner.state().waiting_for else {
                panic!("{prompt:?}: {:?}", runner.state().waiting_for);
            };
            assert_ne!(player, P0, "{prompt:?}");
            runner.act(GameAction::PassPriority).expect("a legal pass");
        }
    }
}

/// A three-player game with full enough libraries, at P0's precombat main phase.
fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, PlayerId(2)] {
        for card in ["Card 1", "Card 2", "Card 3"] {
            scenario.add_card_to_library_top(player, card);
        }
    }
    scenario
}

/// Pass until something other than priority is asked.
fn pass_to_prompt(runner: &mut GameRunner) {
    for _ in 0..12 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("a legal pass");
    }
    panic!("no prompt opened");
}

/// CR 800.4a: P1 controls Planar Chaos. P0, who controls Krark's Thumb, casts Grizzly
/// Bears, and one of the two concedes while P0 chooses which coin to keep.
/// - P1, the controller, leaves: the trigger, its prompt and the run go with them. No coin
///   was flipped, both coins on the table were losses, and the Bears still resolve.
/// - P0, the flipper, leaves: nobody can keep a coin, so the run ends and P1 and P2 play on.
#[test]
fn a_keep_choice_ends_when_the_runs_controller_or_its_flipper_leaves() {
    let db = shared_card_db().expect("printed integration card database");
    for leaver in [P1, P0] {
        let mut scenario = three_players();
        for _ in 0..2 {
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        }
        scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Planar Chaos", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(bears).commit());
        pin(&mut runner, &[L, L]);
        pass_to_prompt(&mut runner);
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::CoinFlipKeepChoice { player: P0, sets, .. } if sets.len() == 1
            ),
            "reach guard: {:?}",
            runner.state().waiting_for
        );
        assert_eq!(
            runner
                .state()
                .active_coin_flip_frame()
                .map(|run| (run.controller, run.flipper)),
            Some((P1, P0)),
            "reach guard: controller and chooser differ"
        );
        reload(&mut runner);

        let mut events = runner
            .act(GameAction::Concede { player_id: leaver })
            .expect("a player may concede")
            .events;

        let state = runner.state();
        assert!(state.resolution_stack.is_empty(), "{leaver:?}");
        assert!(state.resolving_stack_entry.is_none(), "{leaver:?}");
        assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player != leaver));
        assert_eq!(state.stack.len(), usize::from(leaver == P1), "{leaver:?}");
        for _ in 0..4 {
            events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("the others play on")
                    .events,
            );
        }
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::CoinFlipped { .. })),
            "{leaver:?}: no flip has a result"
        );
        assert_eq!(
            runner.state().battlefield.contains(&bears),
            leaver == P1,
            "{leaver:?}"
        );
    }
}

/// P0's "Flip two coins. For each flip you win, each opponent discards a card.", both flips
/// won, at P1's discard in the branch of the first. No printed card has this shape; the
/// nearest is Mutalith Vortex Beast, whose lost flips reach an opponent, so the spell is an
/// effect literal.
fn two_won_coins_at_p1s_discard() -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    for player in [P1, PlayerId(2)] {
        for card in ["Hand 1", "Hand 2", "Hand 3"] {
            scenario.add_creature_to_hand(player, card, 1, 1);
        }
    }
    let mut builder = scenario.add_spell_to_hand(P0, "Two Coins", true);
    builder.with_ability_definition(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::FlipCoins {
            flips: CoinFlipRun::Exactly {
                count: QuantityExpr::Fixed { value: 2 },
                call: Default::default(),
            },
            win_effect: Some(Box::new(parse_effect_chain(
                "Each opponent discards a card.",
                AbilityKind::Spell,
            ))),
            lose_effect: None,
            flipper: TargetFilter::Controller,
        },
    ));
    builder.with_mana_cost(ManaCost::zero());
    let spell = builder.id();
    let mut runner = scenario.build();
    drop(runner.cast(spell).commit());
    pin(&mut runner, &[W, W]);
    pass_to_prompt(&mut runner);
    let WaitingFor::DiscardChoice { player: P1, .. } = &runner.state().waiting_for else {
        panic!("reach guard: {:?}", runner.state().waiting_for);
    };
    assert!(
        runner.state().resolution_stack.iter().any(|frame| matches!(
            frame,
            ResolutionFrame::CoinFlip(pending)
                if matches!(pending.kind, PendingCoinFlipKind::Settling { .. })
        )),
        "reach guard: the run is parked with the second flip's branch owed"
    );
    reload(&mut runner);
    (runner, spell)
}

/// CR 800.4a: P0's "Flip two coins. For each flip you win, each opponent discards a card."
/// asks P1 inside the branch of the first won flip, and P0 concedes there. P1's own answer
/// stands, but the second flip's branch belonged to P0 and never happens.
#[test]
fn a_run_ends_when_its_controller_leaves_while_another_player_answers() {
    let (mut runner, spell) = two_won_coins_at_p1s_discard();

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 may concede");

    let mut after = Drive {
        pauses: Vec::new(),
        flips: Vec::new(),
        events: Vec::new(),
    };
    for _ in 0..12 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::DiscardChoice { cards, .. } => GameAction::SelectCards {
                cards: cards[..1].to_vec(),
            },
            WaitingFor::Priority { .. } if runner.state().resolution_stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        let result = runner.act(action).expect("the action is legal");
        after.events.extend(result.events);
    }
    let state = runner.state();
    assert!(state.resolution_stack.is_empty() && state.stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    for player in &state.players[1..] {
        assert!(player.hand.len() >= 2, "one branch discards one card each");
    }
    assert_eq!(
        state.players[1].hand.len(),
        2,
        "P1 answered the open choice"
    );
    assert_eq!(finished_runs(&after, spell), 0, "the run never finishes");
}

/// CR 800.4a: the same, but P1 concedes at their own discard. P0 still controls the run, so
/// P2 discards for both won flips and the run finishes.
#[test]
fn a_run_goes_on_when_another_player_leaves_at_their_own_discard() {
    let (mut runner, spell) = two_won_coins_at_p1s_discard();
    let mut after = Drive {
        pauses: Vec::new(),
        flips: Vec::new(),
        events: runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("P1 may concede")
            .events,
    };
    for _ in 0..12 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::DiscardChoice { player, cards, .. } => {
                assert_eq!(player, PlayerId(2));
                GameAction::SelectCards {
                    cards: cards[..1].to_vec(),
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        let result = runner.act(action).expect("the action is legal");
        after.events.extend(result.events);
    }
    let state = runner.state();
    assert!(state.resolution_stack.is_empty() && state.stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    assert_eq!(state.players[2].hand.len(), 1, "P2 discards for both flips");
    assert_eq!(finished_runs(&after, spell), 1);
}

/// CR 800.4a + CR 614.12a: Mirror March copies Metallic Mimic twice, and P0 concedes while
/// the first copy asks for its creature type. That copy never entered; it, the second copy,
/// the rest of the trigger and the run go with P0.
#[test]
fn a_run_ends_when_its_controller_leaves_at_a_copy_tokens_entry_choice() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = three_players();
    for _ in 0..2 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Mirror March", Zone::Battlefield, db);
    let mimic = scenario.add_real_card(P0, "Metallic Mimic", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    drop(runner.cast(mimic).commit());
    pass_to_prompt(&mut runner);
    runner
        .act(GameAction::ChooseOption {
            choice: "Sheep".to_string(),
        })
        .expect("the entering Mimic's own choice");
    pin(&mut runner, &[W, W, L]);
    pass_to_prompt(&mut runner);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. })
            && runner.state().active_copy_token().is_none()
            && runner
                .state()
                .resolution_stack
                .iter()
                .any(|frame| matches!(frame, ResolutionFrame::CopyToken(_)))
            && runner
                .state()
                .resolution_stack
                .iter()
                .any(|frame| matches!(frame, ResolutionFrame::CoinFlip(_))),
        "reach guard: a copy asks above its instruction and the parked run: {:?}",
        runner.state().resolution_stack
    );
    reload(&mut runner);

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 may concede");

    let state = runner.state();
    assert!(
        state.resolution_stack.is_empty(),
        "{:?}",
        state.resolution_stack
    );
    assert!(state.resolving_stack_entry.is_none());
    assert_eq!(tokens(&runner, "Metallic Mimic"), 0, "no copy enters");
    for _ in 0..4 {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player != P0)
        );
        runner.act(GameAction::PassPriority).expect("a legal pass");
    }
}

/// Where P1 leaves while Abundance asks about the draw Notion Thief made theirs.
#[derive(Debug, Clone, Copy, PartialEq)]
enum AbundancePrompt {
    UseIt,
    LandOrNonland,
    /// "Put all other cards revealed this way on the bottom of your library in any order."
    BottomOrder,
}

/// P1 controls Notion Thief and Abundance and P0's draw has just become P1's. Go on to
/// `prompt` and let P1 concede there. Returns everything that happened from the concession on.
fn p1_leaves_at_abundance(runner: &mut GameRunner, prompt: AbundancePrompt) -> Vec<GameEvent> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "reach guard: Abundance asks P1: {:?}",
        runner.state().waiting_for
    );
    if prompt != AbundancePrompt::UseIt {
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("P1 may use Abundance");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::NamedChoice { player: P1, .. }
            ),
            "reach guard: P1 chooses land or nonland: {:?}",
            runner.state().waiting_for
        );
    }
    if prompt == AbundancePrompt::BottomOrder {
        runner
            .act(GameAction::ChooseOption {
                choice: "Land".to_string(),
            })
            .expect("P1 may choose land");
    }
    if prompt == AbundancePrompt::BottomOrder {
        // CR 614.11a + CR 117.2e: the reveal follows the choice, with no draw or
        // priority in between.
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::RevealUntilBottomOrder { player: P1, .. }
            ),
            "reach guard: P1 orders the revealed cards: {:?}",
            runner.state().waiting_for
        );
    }
    reload(runner);
    let mut events = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 may concede")
        .events;
    for _ in 0..4 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("the others play on")
                .events,
        );
    }
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player != P1),
        "{prompt:?}: {:?}",
        state.waiting_for
    );
    assert!(
        state.resolution_stack.is_empty() && state.resolving_stack_entry.is_none(),
        "{prompt:?}: {:?}",
        state.resolution_stack
    );
    events
}

fn cards_drawn_by(events: &[GameEvent], player: PlayerId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == player),
        )
        .count()
}

/// How many Glimmer tokens `player` controls: Glimmerburst's instruction after its draw.
fn glimmers(runner: &GameRunner, player: PlayerId) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.name == "Glimmer Token" && object.controller == player)
        .count()
}

/// P0 casts the spell that `add_spell` puts into their hand while P1 controls Notion Thief
/// and Abundance and P2 watches. Returns the spell.
fn cast_beside_thief_and_abundance(
    add_spell: impl FnOnce(&mut GameScenario) -> ObjectId,
    coins: &[bool],
) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = three_players();
    for card in ["Forest", "Grizzly Bears", "Hill Giant"] {
        scenario.add_real_card(P1, card, Zone::Library, db);
    }
    scenario.add_real_card(P1, "Notion Thief", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
    let spell = add_spell(&mut scenario);
    let mut runner = scenario.build();
    pin(&mut runner, coins);
    drop(runner.cast(spell).commit());
    pass_to_prompt(&mut runner);
    (runner, spell)
}

/// CR 800.4a + CR 608.2c: P0 flips three coins and wins the first and the third. Notion
/// Thief turns the first draw into P1's, and P1 leaves while their Abundance asks. That draw
/// is gone, but the run belongs to P0: the third flip still draws a card, now for P0, and
/// then P0 gains the life.
///
/// The spell is an effect literal: no printed card draws inside the branch of one flip while
/// other flips' branches are owed. The nearest is Yusri, Fortune's Flame ("For each flip you
/// win, draw a card."), which draws once for all its won flips, after the run
/// (`yusri_fortunes_flame.rs` tests the same departure there).
#[test]
fn a_run_goes_on_when_another_player_leaves_inside_its_branch() {
    for prompt in [
        AbundancePrompt::UseIt,
        AbundancePrompt::LandOrNonland,
        AbundancePrompt::BottomOrder,
    ] {
        let (mut runner, spell) = cast_beside_thief_and_abundance(
            |scenario| {
                let mut run = AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::FlipCoins {
                        flips: CoinFlipRun::Exactly {
                            count: QuantityExpr::Fixed { value: 3 },
                            call: Default::default(),
                        },
                        win_effect: Some(Box::new(parse_effect_chain(
                            "draw a card",
                            AbilityKind::Spell,
                        ))),
                        lose_effect: None,
                        flipper: TargetFilter::Controller,
                    },
                );
                run.sub_ability = Some(Box::new(parse_effect_chain(
                    "you gain 3 life",
                    AbilityKind::Spell,
                )));
                let mut builder = scenario.add_spell_to_hand(P0, "Counsel", true);
                builder
                    .with_ability_definition(run)
                    .with_mana_cost(ManaCost::zero());
                builder.id()
            },
            &[W, L, W],
        );
        assert!(
            runner
                .state()
                .resolution_stack
                .iter()
                .any(|frame| matches!(frame, ResolutionFrame::CoinFlip(_))),
            "reach guard: the run is parked with two flips' branches owed"
        );
        let life = runner.state().players[0].life;

        let events = p1_leaves_at_abundance(&mut runner, prompt);

        assert_eq!(cards_drawn_by(&events, P1), 0, "{prompt:?}");
        assert_eq!(
            cards_drawn_by(&events, P0),
            1,
            "{prompt:?}: the third flip's draw"
        );
        assert_eq!(runner.state().players[0].life, life + 3, "{prompt:?}");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::EffectResolved { kind: EffectKind::FlipCoins, source_id, .. }
                        if *source_id == spell
                ))
                .count(),
            1,
            "{prompt:?}: the run finishes"
        );
        assert_eq!(
            runner.state().objects[&spell].zone,
            Zone::Graveyard,
            "{prompt:?}"
        );
    }
}

/// CR 800.4a + CR 608.2c: the same without a coin. P0's Glimmerburst ("Draw two cards. Create
/// a 1/1 white Glimmer enchantment creature token.") loses only the card Notion Thief gave to
/// the player who left.
#[test]
fn a_spell_goes_on_when_another_player_leaves_inside_its_replaced_draw() {
    let db = shared_card_db().expect("printed integration card database");
    for prompt in [
        AbundancePrompt::UseIt,
        AbundancePrompt::LandOrNonland,
        AbundancePrompt::BottomOrder,
    ] {
        let (mut runner, spell) = cast_beside_thief_and_abundance(
            |scenario| {
                add_mana(scenario, P0, &[ManaType::Blue], 4);
                scenario.add_real_card(P0, "Glimmerburst", Zone::Hand, db)
            },
            &[],
        );
        assert_eq!(glimmers(&runner, P0), 0, "reach guard: the token is owed");

        let events = p1_leaves_at_abundance(&mut runner, prompt);

        assert_eq!(cards_drawn_by(&events, P1), 0, "{prompt:?}");
        assert_eq!(
            cards_drawn_by(&events, P0),
            1,
            "{prompt:?}: the second draw"
        );
        assert_eq!(glimmers(&runner, P0), 1, "{prompt:?}");
        assert_eq!(
            runner.state().objects[&spell].zone,
            Zone::Graveyard,
            "{prompt:?}"
        );
    }
}

/// CR 614.11a: P0 draws the first card of Divination and uses Abundance on the second, and
/// the game is saved at the land-or-nonland choice. A version-31 save has the reveal beneath
/// the draw and no record of the interrupted draw. It loads and finishes with both cards, as
/// a current save does.
#[test]
fn a_version_31_save_inside_a_replaced_draw_finishes() {
    let db = shared_card_db().expect("printed integration card database");
    for legacy in [false, true] {
        let mut scenario = three_players();
        for card in ["Forest", "Grizzly Bears", "Hill Giant"] {
            scenario.add_real_card(P0, card, Zone::Library, db);
        }
        scenario.add_real_card(P0, "Abundance", Zone::Battlefield, db);
        add_mana(&mut scenario, P0, &[ManaType::Blue], 3);
        let spell = scenario.add_real_card(P0, "Divination", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(spell).commit());
        pass_to_prompt(&mut runner);
        for index in [1, 0] {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("P0 draws the first card and uses Abundance on the second");
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice { player: P0, .. }
        ));

        runner.state_mut().capture_rng_word_pos();
        let mut wire =
            serde_json::to_value(ResolutionStateWire::from_game_state(runner.state().clone()))
                .expect("the paused draw serializes");
        let frames = wire["resolution_frames"]["frames"]
            .as_array_mut()
            .expect("the wire lists its frames");
        let kinds: Vec<_> = frames.iter().map(|frame| frame["type"].clone()).collect();
        assert_eq!(
            kinds,
            ["PostReplacement", "MultiDraw", "AbilityContinuation"]
        );
        let recorded = frames[0]["data"]["drains"][0]
            .as_object_mut()
            .expect("the resident continuation")
            .remove("interrupted_draw");
        let recorded = recorded.expect("a current save records the interrupted draw");
        if legacy {
            frames.rotate_right(1);
            wire["resolution_state_version"] = 31.into();
        } else {
            frames[0]["data"]["drains"][0]["interrupted_draw"] = recorded;
        }
        let restored: ResolutionStateWire =
            serde_json::from_value(wire).expect("the paused draw restores");
        *runner.state_mut() = restored.into_game_state();
        runner.state_mut().rehydrate_rng();

        runner
            .act(GameAction::ChooseOption {
                choice: "Land".to_string(),
            })
            .expect("P0 may choose land");
        // The earlier writer's order leaves priority before the owed reveal.
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner.act(GameAction::PassPriority).expect("a legal pass");
        }
        let cards = match &runner.state().waiting_for {
            WaitingFor::RevealUntilBottomOrder {
                player: P0, cards, ..
            } => cards.clone(),
            other => panic!("legacy {legacy}: expected the bottom order, got {other:?}"),
        };
        runner
            .act(GameAction::SelectCards { cards })
            .expect("P0 orders the other revealed cards");

        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "legacy {legacy}: {:?}",
            state.waiting_for
        );
        assert!(state.resolution_stack.is_empty() && state.stack.is_empty());
        let hand: Vec<_> = state.players[0]
            .hand
            .iter()
            .map(|card| state.objects[card].name.as_str())
            .collect();
        assert_eq!(hand, ["Card 3", "Forest"], "legacy {legacy}");
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    }
}

/// CR 800.4a: P0's own Inspiration makes P1 draw two cards. P0's Notion Thief takes the first, and
/// P0 leaves while their Abundance asks. The spell leaves with P0, so P1 draws nothing.
#[test]
fn a_spell_ends_when_its_controller_leaves_inside_the_draw_they_replaced() {
    let db = shared_card_db().expect("printed integration card database");
    for land_or_nonland in [false, true] {
        let mut scenario = three_players();
        scenario.add_real_card(P0, "Notion Thief", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Abundance", Zone::Battlefield, db);
        add_mana(&mut scenario, P0, &[ManaType::Blue], 4);
        let spell = scenario.add_real_card(P0, "Inspiration", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(spell).target_player(P1).commit());
        pass_to_prompt(&mut runner);
        if land_or_nonland {
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("P0 may use Abundance");
        }
        assert_eq!(
            runner.state().waiting_for.acting_player(),
            Some(P0),
            "reach guard: Abundance asks P0"
        );
        assert!(
            runner
                .state()
                .resolution_stack
                .iter()
                .any(|frame| matches!(frame, ResolutionFrame::MultiDraw(_))),
            "reach guard: P1's draw is in flight"
        );
        reload(&mut runner);
        let events = runner
            .act(GameAction::Concede { player_id: P0 })
            .expect("P0 may concede")
            .events;

        let state = runner.state();
        assert_eq!(cards_drawn_by(&events, P1), 0, "{land_or_nonland}");
        assert!(state.players[1].hand.is_empty(), "{land_or_nonland}");
        assert!(state.resolution_stack.is_empty() && state.stack.is_empty());
        assert!(state.resolving_stack_entry.is_none());
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player != P0),
            "{land_or_nonland}: {:?}",
            state.waiting_for
        );
    }
}

/// CR 800.4a: P0 casts Urza's Guilt ("Each player draws two cards, then discards three cards,
/// then loses 4 life."). P1 uses their own Abundance on their own draw and leaves there. The
/// spell is P0's, so P2 still draws, and the two others still discard and lose the life.
#[test]
fn a_spell_goes_on_when_a_player_leaves_inside_their_own_replaced_draw() {
    let db = shared_card_db().expect("printed integration card database");
    let p2 = PlayerId(2);
    for prompt in [
        AbundancePrompt::UseIt,
        AbundancePrompt::LandOrNonland,
        AbundancePrompt::BottomOrder,
    ] {
        let mut scenario = three_players();
        for card in ["Forest", "Grizzly Bears", "Hill Giant"] {
            scenario.add_real_card(P1, card, Zone::Library, db);
        }
        scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
        add_mana(&mut scenario, P0, &[ManaType::Blue, ManaType::Black], 4);
        let spell = scenario.add_real_card(P0, "Urza's Guilt", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(spell).commit());
        pass_to_prompt(&mut runner);
        assert_eq!(
            [0, 2].map(|seat: usize| runner.state().players[seat].hand.len()),
            [2, 0],
            "reach guard: P0 drew, and P2's draw is owed"
        );
        let life = [P0, p2].map(|player| runner.life(player));

        let events = p1_leaves_at_abundance(&mut runner, prompt);

        assert_eq!(cards_drawn_by(&events, p2), 2, "{prompt:?}: P2 draws");
        for (player, life) in [P0, p2].into_iter().zip(life) {
            let seat = &runner.state().players[usize::from(player.0)];
            assert!(seat.hand.is_empty(), "{prompt:?}: {player:?} discards");
            assert_eq!(seat.life, life - 4, "{prompt:?}: {player:?}");
        }
    }
}

/// Pass, keeping every stolen spell's targets, until another prompt opens.
fn pass_declining_to_prompt(runner: &mut GameRunner) {
    for _ in 0..12 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            _ => return,
        };
        runner.act(action).expect("a legal answer");
    }
    panic!("no prompt opened");
}

/// CR 800.4a + CR 109.4 + CR 608.2m: P1's Glimmerburst resolves under P2, who took it with
/// Commandeer. Notion Thief takes the first draw back for P1, who leaves while Abundance
/// asks. P1's card leaves the game with them, but the spell is P2's: they draw the second
/// card and create the token.
#[test]
fn a_stolen_spell_goes_on_when_its_caster_leaves_inside_its_replaced_draw() {
    let db = shared_card_db().expect("printed integration card database");
    let p2 = PlayerId(2);
    for prompt in [AbundancePrompt::UseIt, AbundancePrompt::LandOrNonland] {
        let mut scenario = three_players();
        scenario.add_real_card(P1, "Notion Thief", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
        add_mana(&mut scenario, P1, &[ManaType::Blue], 4);
        let spell = scenario.add_real_card(P1, "Glimmerburst", Zone::Hand, db);
        add_mana(&mut scenario, p2, &[ManaType::Blue; 2], 7);
        let commandeer = scenario.add_real_card(p2, "Commandeer", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.act(GameAction::PassPriority).expect("P0 passes");
        drop(runner.cast(spell).commit());
        runner.act(GameAction::PassPriority).expect("P1 passes");
        drop(runner.cast(commandeer).target_object(spell).commit());
        pass_declining_to_prompt(&mut runner);
        assert_eq!(
            runner.state().objects[&spell].controller,
            p2,
            "reach guard: P2 controls the spell"
        );
        assert_eq!(glimmers(&runner, p2), 0, "reach guard: the token is owed");

        let events = p1_leaves_at_abundance(&mut runner, prompt);

        assert_eq!(
            cards_drawn_by(&events, p2),
            1,
            "{prompt:?}: the second draw"
        );
        assert_eq!(glimmers(&runner, p2), 1, "{prompt:?}");
    }
}

/// CR 800.4a: P0's Inspiration targets P0, and P1 takes it with Commandeer. P1's Notion Thief
/// makes P0's first draw theirs, and P1 leaves while Abundance asks. Their control of the
/// spell ends, so it is P0's again, and P0 draws the second card.
#[test]
fn a_stolen_spell_goes_on_when_its_thief_leaves_inside_the_draw_they_replaced() {
    let db = shared_card_db().expect("printed integration card database");
    for prompt in [AbundancePrompt::UseIt, AbundancePrompt::LandOrNonland] {
        let mut scenario = three_players();
        scenario.add_real_card(P1, "Notion Thief", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
        add_mana(&mut scenario, P0, &[ManaType::Blue], 4);
        let spell = scenario.add_real_card(P0, "Inspiration", Zone::Hand, db);
        add_mana(&mut scenario, P1, &[ManaType::Blue; 2], 7);
        let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(spell).target_player(P0).commit());
        runner.act(GameAction::PassPriority).expect("P0 passes");
        drop(runner.cast(commandeer).target_object(spell).commit());
        pass_declining_to_prompt(&mut runner);
        assert_eq!(
            runner.state().objects[&spell].controller,
            P1,
            "reach guard: P1 controls the spell"
        );

        let events = p1_leaves_at_abundance(&mut runner, prompt);

        assert_eq!(
            cards_drawn_by(&events, P0),
            1,
            "{prompt:?}: the second draw"
        );
        assert_eq!(
            runner.state().objects[&spell].zone,
            Zone::Graveyard,
            "{prompt:?}"
        );
    }
}
