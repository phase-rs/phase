//! Issue #11207: a rider on the creature an instruction just exiled ("Exile
//! target creature. It gains ...") reached only the merged permanent's surviving
//! object. CR 731.3c: an effect that can find the new object a merged permanent
//! becomes as it leaves the battlefield finds all of those objects, and the same
//! actions are taken upon each of them.
//!
//! Every pile here is built by casting Gemrazer for its mutate cost.

use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{TargetFilter, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::game_state::{CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind, SuspendCount};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SUSPEND: &str = "Exile target creature and put two time counters on it. If it doesn't have suspend, it gains suspend. (At the beginning of its owner's upkeep, they remove a time counter. When the last is removed, they may play it without paying its mana cost. If it's a creature, it has haste.)";
const TAWNOS_ENDURES: &str = "Exile target creature. It gains \"At the beginning of your upkeep, if this card is exiled, it perpetually gets +1/+1, then you may put it onto the battlefield.\"";
const CANDELA: &str = "Flash\nWhen Candela enters, return up to one target creature you control to its owner's hand. It perpetually gets +1/+1.\nStation\n8+ | Flying\nWhenever Candela deals combat damage to a player, you may put a creature card with mana value 3 or less from your hand onto the battlefield.";

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    host: ObjectId,
    gemrazer: ObjectId,
}

/// P0 controls a 2/2 Beast and holds Gemrazer and the card `add` puts in hand.
fn board_with(add: impl FnOnce(&mut GameScenario) -> ObjectId) -> Board {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add(&mut scenario);
    let host = scenario
        .add_creature(P0, "Host Beast", 2, 2)
        .with_subtypes(vec!["Beast"])
        .id();
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    scenario.with_library_top(P0, &["Filler A", "Filler B", "Filler C", "Filler D"]);
    scenario.with_library_top(P1, &["Filler E", "Filler F", "Filler G", "Filler H"]);
    Board {
        runner: scenario.build(),
        spell,
        host,
        gemrazer,
    }
}

fn one_mana(color: ManaCostShard) -> ManaCost {
    ManaCost::Cost {
        generic: 0,
        shards: vec![color],
    }
}

fn instant_board(name: &str, oracle: &str, color: ManaCostShard) -> Board {
    board_with(|scenario| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, true, oracle)
            .with_mana_cost(one_mana(color))
            .id()
    })
}

impl Board {
    fn fund(&mut self, colors: &[ManaType]) {
        for &color in colors {
            self.runner.state_mut().players[0]
                .mana_pool
                .add(ManaUnit::new(color, ObjectId(0), false, vec![]));
        }
    }

    /// CR 702.140a + CR 702.140c: cast Gemrazer for its mutate cost onto the
    /// host and put it on `side`.
    fn mutate(&mut self, side: MergeSide) {
        self.fund(&[ManaType::Green; 3]);
        self.runner
            .cast(self.gemrazer)
            .casting_variant(CastingVariant::Mutate)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .target_object(self.host)
            .commit();
        self.runner.advance_until_stack_empty();
        self.runner
            .act(GameAction::ChooseMutateMergeSide { side })
            .expect("the merge placement is accepted");
        self.runner.advance_until_stack_empty();
        assert!(
            self.runner.state().objects[&self.host]
                .merged_components
                .contains(&self.gemrazer),
            "reach guard: the host and Gemrazer are one merged permanent"
        );
    }

    /// Cast the held spell at the host.
    fn cast(&mut self, mana: &[ManaType]) {
        self.fund(mana);
        self.runner
            .cast(self.spell)
            .target_object(self.host)
            .resolve();
        self.assert_settled();
    }

    fn assert_settled(&self) {
        assert!(
            self.runner.state().stack.is_empty()
                && matches!(self.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "the board settles to priority, got {:?}",
            self.runner.state().waiting_for
        );
    }

    fn zone(&self, id: ObjectId) -> Zone {
        self.runner.state().objects[&id].zone
    }

    fn counters(&self, id: ObjectId, kind: CounterType) -> u32 {
        self.runner.state().objects[&id]
            .counters(Reader::Outside)
            .get(&kind)
            .copied()
            .unwrap_or(0)
    }

    fn has_suspend(&self, id: ObjectId) -> bool {
        object_has_effective_keyword_kind(self.runner.state(), id, KeywordKind::Suspend)
    }

    /// Continuous effects bound to exactly `id`.
    fn grants(&self, id: ObjectId) -> usize {
        self.runner
            .state()
            .transient_continuous_effects
            .iter()
            .filter(|effect| effect.affected == TargetFilter::SpecificObject { id })
            .count()
    }

    /// Give `id` suspend as if printed. On the host this is a printed board:
    /// Durkwood Baloth ("Suspend 5—{G}") under Gemrazer. No printed mutate card
    /// has suspend, so a board that gives it to Gemrazer is synthetic; Durkwood
    /// Baloth under Gemrazer is the nearest printed one.
    fn print_suspend(&mut self, id: ObjectId) {
        let suspend = Keyword::Suspend {
            count: SuspendCount::Fixed(3),
            cost: ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            },
        };
        let object = self.runner.state_mut().objects.get_mut(&id).unwrap();
        object.keywords.push(suspend.clone());
        object.base_keywords.push(suspend);
    }

    /// Advance to P0's next upkeep with its triggers on the stack.
    fn advance_to_own_upkeep(&mut self) {
        let turn = self.runner.state().turn_number;
        for _ in 0..4 {
            self.runner.advance_to_upkeep();
            let state = self.runner.state();
            if state.active_player == P0 && state.turn_number > turn {
                return;
            }
            self.runner.advance_to_end_step();
        }
        panic!("P0's next upkeep was not reached");
    }
}

fn suspend_board() -> Board {
    instant_board("Suspend", SUSPEND, ManaCostShard::Blue)
}

/// Both cards get the two time counters and suspend, and both granted upkeep
/// abilities work (CR 702.62a).
#[test]
fn suspend_suspends_every_card_of_a_merged_creature() {
    for side in [MergeSide::Top, MergeSide::Bottom] {
        let mut board = suspend_board();
        board.mutate(side);
        board.cast(&[ManaType::Blue]);
        let cards = [board.host, board.gemrazer];
        for id in cards {
            assert_eq!(board.zone(id), Zone::Exile, "reach guard: {id:?} is exiled");
            assert_eq!(
                board.counters(id, CounterType::Time),
                2,
                "{side:?}: CR 731.3c: {id:?} gets the two time counters"
            );
            assert!(
                board.has_suspend(id),
                "{side:?}: CR 731.3c: {id:?} gains suspend"
            );
            assert_eq!(board.grants(id), 1, "{side:?}: one grant on {id:?}");
        }

        board.advance_to_own_upkeep();
        board.runner.advance_until_stack_empty();
        for id in cards {
            assert_eq!(
                board.counters(id, CounterType::Time),
                1,
                "{side:?}: {id:?} loses a time counter at its owner's upkeep"
            );
        }
    }
}

/// "If it doesn't have suspend" is answered by each card for itself. The merged
/// permanent has the abilities of every component (CR 702.140e), so reading it
/// once would deny the grant to the card that lacks suspend.
#[test]
fn suspend_grants_only_the_component_without_suspend() {
    for printed_on_host in [true, false] {
        let mut board = suspend_board();
        let (printed, other) = if printed_on_host {
            (board.host, board.gemrazer)
        } else {
            (board.gemrazer, board.host)
        };
        board.print_suspend(printed);
        board.mutate(MergeSide::Top);
        assert!(
            board.has_suspend(board.host),
            "reach guard: CR 702.140e: the merged permanent has suspend"
        );
        board.cast(&[ManaType::Blue]);

        for id in [printed, other] {
            assert_eq!(board.zone(id), Zone::Exile, "reach guard: {id:?} is exiled");
            assert_eq!(board.counters(id, CounterType::Time), 2);
            assert!(board.has_suspend(id), "both cards end up with suspend");
        }
        assert_eq!(
            (board.grants(printed), board.grants(other)),
            (0, 1),
            "printed_on_host={printed_on_host}: only the card without suspend gains it"
        );
    }
}

/// Control: with every component already having suspend, nothing is granted; an
/// unmerged creature is unaffected by the component search.
#[test]
fn suspend_control_boards_keep_one_gate_and_one_recipient() {
    let mut all_printed = suspend_board();
    all_printed.print_suspend(all_printed.host);
    all_printed.print_suspend(all_printed.gemrazer);
    all_printed.mutate(MergeSide::Top);
    all_printed.cast(&[ManaType::Blue]);
    for id in [all_printed.host, all_printed.gemrazer] {
        assert_eq!(all_printed.counters(id, CounterType::Time), 2);
        assert_eq!(all_printed.grants(id), 0, "{id:?} already has suspend");
    }

    let mut unmerged = suspend_board();
    unmerged.cast(&[ManaType::Blue]);
    assert_eq!(unmerged.counters(unmerged.host, CounterType::Time), 2);
    assert_eq!(unmerged.grants(unmerged.host), 1);
    assert_eq!(unmerged.zone(unmerged.gemrazer), Zone::Hand);
    assert_eq!(unmerged.grants(unmerged.gemrazer), 0);
}

/// Each exiled card gains the quoted ability. The engine does not yet collect a
/// quoted trigger granted to a card outside the battlefield (an unmerged creature
/// behaves the same), so this pins the grant and not the upkeep return.
#[test]
fn tawnos_endures_grants_its_ability_to_every_card_of_a_merged_creature() {
    for side in [MergeSide::Top, MergeSide::Bottom] {
        let mut board = instant_board("Tawnos Endures", TAWNOS_ENDURES, ManaCostShard::White);
        board.mutate(side);
        board.cast(&[ManaType::White]);
        let cards = [board.host, board.gemrazer];
        for id in cards {
            assert_eq!(board.zone(id), Zone::Exile, "reach guard: {id:?} is exiled");
            assert_eq!(
                board.grants(id),
                1,
                "{side:?}: CR 731.3c: {id:?} gains the quoted ability"
            );
        }
    }
}

/// The perpetual form of the rider: "It perpetually gets +1/+1" edits every card
/// the returned merged creature became.
#[test]
fn candela_edits_every_card_of_a_returned_merged_creature() {
    let mut board = board_with(|scenario| {
        scenario
            .add_creature_to_hand_from_oracle(P0, "Candela, Aegis of Adagia", 1, 1, CANDELA)
            .with_mana_cost(one_mana(ManaCostShard::White))
            .id()
    });
    board.mutate(MergeSide::Top);
    board.fund(&[ManaType::White]);
    board.runner.cast(board.spell).commit();
    board.runner.advance_until_stack_empty();
    board
        .runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(board.host)],
        })
        .expect("Candela's trigger targets the merged creature");
    board.runner.advance_until_stack_empty();
    board.assert_settled();
    for id in [board.host, board.gemrazer] {
        assert_eq!(board.zone(id), Zone::Hand, "reach guard: {id:?} returned");
        assert_eq!(
            board.runner.state().objects[&id].perpetual_mods.len(),
            1,
            "CR 731.3c: {id:?} perpetually got +1/+1"
        );
    }
}
