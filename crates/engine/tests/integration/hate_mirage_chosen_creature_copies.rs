//! Hate Mirage (#12260) through the real cast pipeline.
//!
//! The copy sentence, "For each of those creatures, create a token that's a copy of that
//! creature", was not supported. "Those tokens" and "them" then fell back to the chosen creatures:
//! no token was made, and the original creatures gained haste and were exiled at the end step.
//!
//! Red Sun's Twilight ends with the same two sentences. Cast with X = 5 or more and no targets, it
//! gave haste to the tokens an earlier spell made, and exiled them at the end step.
//!
//! Rulings the tests follow:
//! - Hate Mirage: "If one of the two target creatures become illegal, you create one token that's
//!   a copy of the one that's still a legal target. You don't create two tokens."
//! - Twinflame: "If all of the spell's targets are illegal when the spell tries to resolve, it
//!   won't resolve and none of its effects will happen."

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

// Verbatim Oracle text.
const HATE_MIRAGE: &str = "Choose up to two target creatures you don't control. For each of \
    those creatures, create a token that's a copy of that creature. Those tokens gain haste. \
    Exile them at the beginning of the next end step.";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const RED_SUNS_TWILIGHT: &str = "Destroy up to X target artifacts. If X is 5 or more, for each \
    artifact destroyed this way, create a token that's a copy of it. Those tokens gain haste. \
    Exile them at the beginning of the next end step.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";

/// The most passes one step of a test needs, so that a stuck game fails with a message.
const PASS_LIMIT: usize = 20;

/// The printed name, power, toughness and creature type of a creature without abilities.
type Printed = (&'static str, i32, i32, &'static str);

const GRIZZLY_BEARS: Printed = ("Grizzly Bears", 2, 2, "Bear");
const HILL_GIANT: Printed = ("Hill Giant", 3, 3, "Giant");
const GRAY_OGRE: Printed = ("Gray Ogre", 2, 2, "Ogre");

/// P0 controls nothing and holds Hate Mirage, Raise the Alarm and Red Sun's Twilight. P1 controls
/// the three creatures and holds Unsummon. Every spell is free to cast, except that Red Sun's
/// Twilight has its printed cost, {X}{R}{R}. P0 has the mana to pay it with X = 5.
struct Board {
    runner: GameRunner,
    mirage: ObjectId,
    alarm: ObjectId,
    twilight: ObjectId,
    unsummon: ObjectId,
    bears: ObjectId,
    giant: ObjectId,
    /// Never chosen.
    ogre: ObjectId,
}

impl Board {
    fn new() -> Self {
        let mut scenario = GameScenario::new();
        // The second main phase, so that no attack comes before the end step.
        scenario.at_phase(Phase::PostCombatMain);
        let [bears, giant, ogre] =
            [GRIZZLY_BEARS, HILL_GIANT, GRAY_OGRE].map(|(name, power, toughness, subtype)| {
                scenario
                    .add_creature(P1, name, power, toughness)
                    .with_subtypes(vec![subtype])
                    .id()
            });
        let mut add_spell = |player, name, is_instant, text| {
            scenario
                .add_spell_to_hand_from_oracle(player, name, is_instant, text)
                .with_mana_cost(ManaCost::zero())
                .id()
        };
        let mirage = add_spell(P0, "Hate Mirage", false, HATE_MIRAGE);
        let alarm = add_spell(P0, "Raise the Alarm", true, RAISE_THE_ALARM);
        let unsummon = add_spell(P1, "Unsummon", true, UNSUMMON);
        let twilight = scenario
            .add_spell_to_hand_from_oracle(P0, "Red Sun's Twilight", false, RED_SUNS_TWILIGHT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red, ManaCostShard::Red],
                generic: 0,
            })
            .id();
        let red = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(P0, vec![red; 7]);
        Self {
            runner: scenario.build(),
            mirage,
            alarm,
            twilight,
            unsummon,
            bears,
            giant,
            ogre,
        }
    }

    /// Casts `spell`, with `x` for the X in its cost, and checks that it waits on the stack with
    /// exactly `targets`.
    fn cast_spell(
        &mut self,
        spell: ObjectId,
        x: Option<u32>,
        targets: &[ObjectId],
    ) -> CastCommit<'_> {
        let mut cast = self.runner.cast(spell).target_objects(targets);
        if let Some(x) = x {
            cast = cast.x(x);
        }
        let commit = cast.commit();
        let chosen = commit
            .state()
            .stack
            .last()
            .and_then(|entry| entry.ability())
            .map(|ability| ability.targets.clone());
        let expected: Vec<_> = targets.iter().copied().map(TargetRef::Object).collect();
        assert_eq!(chosen, Some(expected), "the spell has the chosen targets");
        commit
    }

    fn cast_mirage(&mut self, targets: &[ObjectId]) -> CastCommit<'_> {
        self.cast_spell(self.mirage, None, targets)
    }

    /// Casts Hate Mirage, lets P1 return `returned` to hand with Unsummon in response, and then
    /// resolves Hate Mirage.
    fn cast_mirage_into_unsummon(
        &mut self,
        targets: &[ObjectId],
        returned: ObjectId,
    ) -> CastOutcome {
        let (mirage, unsummon) = (self.mirage, self.unsummon);
        let mut commit = self.cast_mirage(targets);
        commit
            .act(GameAction::PassPriority)
            .expect("P0 can pass priority");
        assert!(
            matches!(
                commit.state().waiting_for,
                WaitingFor::Priority { player: P1 }
            ),
            "P1 must be able to respond, got {:?}",
            commit.state().waiting_for
        );
        commit.cast(unsummon).target_object(returned).commit();
        for _ in 0..PASS_LIMIT {
            let state = commit.state();
            if state.stack.len() == 1 {
                break;
            }
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { .. }),
                "unexpected prompt while Unsummon resolves: {:?}",
                state.waiting_for
            );
            commit
                .act(GameAction::PassPriority)
                .expect("a player with priority can pass");
        }
        let waiting: Vec<_> = commit.state().stack.iter().map(|entry| entry.id).collect();
        assert_eq!(waiting, [mirage], "Unsummon resolves before Hate Mirage");
        assert_in_p1s_hand(commit.state(), returned);
        commit.resolve()
    }

    /// Resolves Raise the Alarm and returns its two Soldiers. They are now the last tokens
    /// created, so "those tokens" or "them" would pick them up if it named the wrong tokens.
    fn raise_the_alarm(&mut self) -> Vec<ObjectId> {
        self.runner.cast(self.alarm).resolve();
        let state = self.runner.state();
        let soldiers = state.last_created_token_ids.clone();
        assert_eq!(names(state, &soldiers), ["Soldier Token", "Soldier Token"]);
        soldiers
    }

    /// Goes on to this turn's end step, resolves what triggers there, and returns the permanents
    /// that were exiled.
    fn exiled_by_the_end_step(&mut self) -> Vec<ObjectId> {
        let mut events = self.runner.advance_to_phase_collecting_events(Phase::End);
        for _ in 0..PASS_LIMIT {
            if self.runner.state().stack.is_empty() {
                break;
            }
            events.extend(
                self.runner
                    .pass_holding_team()
                    .expect("the end step needs only priority passes"),
            );
        }
        let state = self.runner.state();
        assert_eq!(state.phase, Phase::End, "the game is in the end step");
        assert!(state.stack.is_empty(), "every trigger has resolved");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "nothing in the end step waits on a prompt, got {:?}",
            state.waiting_for
        );
        events
            .iter()
            .filter_map(|event| {
                if let GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Exile,
                    ..
                } = event
                {
                    Some(*object_id)
                } else {
                    None
                }
            })
            .collect()
    }

    /// Chooses Grizzly Bears and then Hill Giant, returns one of them to hand in response, and
    /// checks that only the other one, `kept`, is copied.
    fn assert_only_the_legal_target_is_copied(
        &mut self,
        returned: ObjectId,
        kept: ObjectId,
        copy_of: Printed,
    ) {
        let untouched = [kept, self.ogre];
        let outcome = self.cast_mirage_into_unsummon(&[self.bears, self.giant], returned);
        let copies = assert_hasty_copies(outcome.state(), &[copy_of]);
        assert_in_p1s_hand(outcome.state(), returned);
        assert_untouched(outcome.state(), &untouched);

        assert_eq!(self.exiled_by_the_end_step(), copies);
        let state = self.runner.state();
        assert!(p0_tokens(state).is_empty(), "the copy is gone");
        assert_in_p1s_hand(state, returned);
        assert_untouched(state, &untouched);
    }

    /// Makes two Soldiers and then casts `spell` with no targets. Checks that nothing is copied,
    /// and that the Soldiers neither gain haste nor are exiled at the end step.
    fn assert_does_nothing_without_targets(&mut self, spell: ObjectId, x: Option<u32>) {
        let originals = [self.bears, self.giant, self.ogre];
        let soldiers = self.raise_the_alarm();
        let state = self.runner.state();
        assert_eq!(
            state.last_created_token_ids,
            p0_tokens(state),
            "before the cast, the last tokens created are P0's two Soldiers"
        );

        let outcome = self.cast_spell(spell, x, &[]).resolve();
        assert_eq!(
            stack_outcomes(&outcome, spell),
            [StackResolutionOutcome::Resolved]
        );
        let state = outcome.state();
        assert!(
            state.last_created_token_ids.is_empty(),
            "the spell made no token, so no token counts as the last one created"
        );
        assert_eq!(p0_tokens(state), soldiers, "no copy is made");
        for soldier in &soldiers {
            assert!(!has_haste(state, *soldier), "a Soldier does not gain haste");
        }
        assert_untouched(state, &originals);

        assert!(self.exiled_by_the_end_step().is_empty());
        let state = self.runner.state();
        assert_eq!(p0_tokens(state), soldiers, "both Soldiers remain");
        assert_untouched(state, &originals);
    }
}

fn names<'a>(state: &'a GameState, ids: &[ObjectId]) -> Vec<&'a str> {
    ids.iter()
        .map(|id| state.objects[id].name.as_str())
        .collect()
}

/// The tokens P0 controls, oldest first.
fn p0_tokens(state: &GameState) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.is_token && object.controller == P0
        })
        .collect()
}

fn has_haste(state: &GameState, id: ObjectId) -> bool {
    object_has_effective_keyword_kind(state, id, KeywordKind::Haste)
}

fn stack_outcomes(outcome: &CastOutcome, spell: ObjectId) -> Vec<StackResolutionOutcome> {
    outcome
        .events()
        .iter()
        .filter_map(|event| {
            if let GameEvent::StackResolved { object_id, outcome } = event {
                (*object_id == spell).then_some(*outcome)
            } else {
                None
            }
        })
        .collect()
}

/// Checks that P0's only tokens are one copy of each creature in `expected`, all with haste, and
/// returns them.
fn assert_hasty_copies(state: &GameState, expected: &[Printed]) -> Vec<ObjectId> {
    let copies = p0_tokens(state);
    let expected_names: Vec<_> = expected.iter().map(|(name, ..)| *name).collect();
    assert_eq!(
        names(state, &copies),
        expected_names,
        "one copy of each chosen creature that is still a legal target"
    );
    for (id, (name, power, toughness, subtype)) in copies.iter().zip(expected) {
        let copy = &state.objects[id];
        assert_eq!(
            (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
            (Some(*power), Some(*toughness)),
            "power and toughness of the copy of {name}"
        );
        assert_eq!(copy.card_types.subtypes, [*subtype]);
        assert!(has_haste(state, *id), "the copy of {name} gains haste");
    }
    copies
}

/// Checks that the spell did nothing to these creatures of P1.
fn assert_untouched(state: &GameState, creatures: &[ObjectId]) {
    for id in creatures {
        let creature = &state.objects[id];
        assert_eq!(
            (creature.zone, creature.controller),
            (Zone::Battlefield, P1),
            "{} stays on the battlefield under P1's control",
            creature.name
        );
        assert!(
            !has_haste(state, *id),
            "{} does not gain haste",
            creature.name
        );
    }
}

fn assert_in_p1s_hand(state: &GameState, card: ObjectId) {
    assert_eq!(state.objects[&card].zone, Zone::Hand);
    assert!(state.players[1].hand.contains(&card));
}

/// CR 707.2: each copy has the copiable values of the chosen creature it copies. The exile takes
/// those copies only: not the creatures they copy, and not the tokens P0 made after them.
#[test]
fn each_chosen_creature_gets_one_copy_until_the_end_step() {
    let mut board = Board::new();
    let targets = [board.bears, board.giant];
    let originals = [board.bears, board.giant, board.ogre];

    let outcome = board.cast_mirage(&targets).resolve();
    let copies = assert_hasty_copies(outcome.state(), &[GRIZZLY_BEARS, HILL_GIANT]);
    assert_untouched(outcome.state(), &originals);

    let soldiers = board.raise_the_alarm();
    assert_eq!(board.exiled_by_the_end_step(), copies);
    let state = board.runner.state();
    assert_eq!(p0_tokens(state), soldiers, "only the Soldiers remain");
    assert_untouched(state, &originals);
}

/// CR 115.6: "up to two" also allows no target. Nothing is copied, so "those tokens" and "them"
/// name no token, not even the ones P0 made before.
#[test]
fn no_chosen_creature_means_no_copy_and_no_effect_on_earlier_tokens() {
    let mut board = Board::new();
    board.assert_does_nothing_without_targets(board.mirage, None);
}

/// CR 115.6: the "up to X" of Red Sun's Twilight also allows no target. With X = 5 its copy
/// sentence applies, but nothing was destroyed, so "those tokens" and "them" name no token, not
/// even the ones P0 made before.
#[test]
fn red_suns_twilight_without_targets_leaves_earlier_tokens_alone() {
    let mut board = Board::new();
    board.assert_does_nothing_without_targets(board.twilight, Some(5));
}

/// CR 608.2b: the first target is illegal on resolution, so only the second one is copied.
#[test]
fn a_first_target_returned_to_hand_is_not_copied() {
    let mut board = Board::new();
    let (returned, kept) = (board.bears, board.giant);
    board.assert_only_the_legal_target_is_copied(returned, kept, HILL_GIANT);
}

/// CR 608.2b: the second target is illegal on resolution, so only the first one is copied.
#[test]
fn a_second_target_returned_to_hand_is_not_copied() {
    let mut board = Board::new();
    let (returned, kept) = (board.giant, board.bears);
    board.assert_only_the_legal_target_is_copied(returned, kept, GRIZZLY_BEARS);
}

/// CR 608.2b: the only target is illegal, so the spell doesn't resolve.
#[test]
fn an_only_target_returned_to_hand_stops_the_spell() {
    let mut board = Board::new();
    let returned = board.bears;
    let others = [board.giant, board.ogre];

    let outcome = board.cast_mirage_into_unsummon(&[returned], returned);
    assert_eq!(
        stack_outcomes(&outcome, board.mirage),
        [StackResolutionOutcome::AllTargetsIllegal]
    );
    assert!(p0_tokens(outcome.state()).is_empty(), "no copy is made");
    assert_in_p1s_hand(outcome.state(), returned);
    assert_untouched(outcome.state(), &others);

    assert!(board.exiled_by_the_end_step().is_empty());
    let state = board.runner.state();
    assert!(p0_tokens(state).is_empty());
    assert_in_p1s_hand(state, returned);
    assert_untouched(state, &others);
}
