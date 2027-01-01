//! "If N or more ... returned this way" (Flood of Tears, Long Rest), part of
//! phase-rs/phase#12759.
//!
//! CR 608.2c: the later instruction counts what the preceding return actually
//! returned, including members delivered after a replacement pause (a commander's
//! CR 903.9b hand-or-command-zone choice).
//!
//! Flood of Tears names no destination, so a permanent a replacement sent
//! elsewhere still counts (its ruling). Long Rest names "your hand", so only
//! cards that arrived there count (CR 614.6).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const TO_COMMAND: &str = "command zone";
const TO_HAND: &str = "hand";

const FLOOD_OF_TEARS: &str = "Return all nonland permanents to their owners' hands. If you return \
four or more nontoken permanents you control this way, you may put a permanent card from your \
hand onto the battlefield.";
const LONG_REST: &str = "Return X target cards with different mana values from your graveyard to \
your hand. If eight or more cards were returned to your hand this way, your life total becomes \
equal to your starting life total. Exile Long Rest.";
const FAERIE_SLUMBER_PARTY: &str = "Return all creatures to their owners' hands. For each \
opponent who controlled a creature returned this way, you create two 1/1 blue Faerie creature \
tokens with flying and \"This token can block only creatures with flying.\"";
const DREGSCAPE_ZOMBIE: &str = "Unearth {B} ({B}: Return this card from your graveyard to the \
battlefield. It gains haste. Exile it at the beginning of the next end step or if it would leave \
the battlefield. Unearth only as a sorcery.)";

/// Answer a commander's CR 903.9b prompt, asked of its owner.
fn choose_commander_destination(
    runner: &mut GameRunner,
    owner: PlayerId,
    commander: ObjectId,
    wanted: &str,
) {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the commander's replacement choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, owner);
    let index = candidates
        .iter()
        .position(|c| {
            c.source_id == commander && c.description.to_ascii_lowercase().contains(wanted)
        })
        .unwrap_or_else(|| panic!("expected a {wanted:?} candidate, got {candidates:?}"));
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("commander destination choice must be accepted");
}

#[derive(Clone, Copy)]
enum Extra {
    None,
    Token,
    /// Owned by P1, controlled by P0.
    Stolen,
    /// Owned by P0, controlled by P1.
    GivenAway,
    /// P0's commander, sent where the string says.
    Commander(&'static str),
    /// Dregscape Zombie returned by its own unearth ability.
    Unearthed,
}

struct Flood {
    runner: GameRunner,
    held: ObjectId,
    own: Vec<ObjectId>,
    extra: Option<ObjectId>,
    others: Vec<ObjectId>,
}

impl Flood {
    fn prompted(&self) -> bool {
        matches!(
            self.runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        )
    }

    fn zone(&self, id: ObjectId) -> Zone {
        self.runner.state().objects[&id].zone
    }

    /// Every nonland permanent has left and the held card has not moved.
    fn assert_returned_without_put(&self) {
        assert!(
            matches!(self.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "got {:?}",
            self.runner.state().waiting_for
        );
        assert_eq!(self.zone(self.held), Zone::Hand);
        let battlefield = &self.runner.state().battlefield;
        for id in self.own.iter().chain(&self.extra).chain(&self.others) {
            assert!(!battlefield.contains(id), "{id:?} must have left");
        }
    }
}

/// P0 casts Flood of Tears with `own` ordinary creatures plus `extra`; P1 and
/// P2 each control a creature that must not count.
fn flood(own: usize, extra: Extra) -> Flood {
    let mut scenario = match extra {
        Extra::Commander(_) => GameScenario::new_with_format(FormatConfig::commander(), 3, 42),
        _ => GameScenario::new_n_player(3, 42),
    };
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Flood of Tears", false, FLOOD_OF_TEARS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 4,
        })
        .id();
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let held = scenario
        .add_creature_to_hand(P0, "Held Creature", 1, 1)
        .id();
    // First on the battlefield, so a commander pauses before the other moves.
    let extra_id = match extra {
        Extra::None => None,
        Extra::Token => Some(scenario.add_vanilla(P0, 1, 1)),
        Extra::Stolen => Some(
            scenario
                .add_creature(P1, "Stolen Creature", 2, 2)
                .controlled_by(P0)
                .id(),
        ),
        Extra::GivenAway => Some(
            scenario
                .add_creature(P0, "Given Away Creature", 2, 2)
                .controlled_by(P1)
                .id(),
        ),
        Extra::Commander(_) => Some(
            scenario
                .add_creature(P0, "Commander", 2, 2)
                .commander()
                .id(),
        ),
        Extra::Unearthed => {
            scenario.add_basic_land(P0, ManaColor::Black);
            Some(
                scenario
                    .add_creature_to_graveyard(P0, "Dregscape Zombie", 2, 1)
                    .from_oracle_text(DREGSCAPE_ZOMBIE)
                    .id(),
            )
        }
    };
    let own: Vec<ObjectId> = (0..own).map(|_| scenario.add_vanilla(P0, 2, 2)).collect();
    let others = vec![
        scenario.add_vanilla(P1, 2, 2),
        scenario.add_vanilla(P2, 2, 2),
    ];
    let mut runner = scenario.build();

    if let Some(id) = extra_id {
        match extra {
            Extra::Token => {
                runner
                    .state_mut()
                    .objects
                    .get_mut(&id)
                    .expect("token exists")
                    .is_token = true;
            }
            Extra::Unearthed => {
                let outcome = runner.activate(id, 0).resolve();
                assert_eq!(outcome.zone_of(id), Zone::Battlefield);
            }
            _ => {}
        }
    }

    runner.cast(spell).commit().stop_at_optional().resolve();
    if let (Some(id), Extra::Commander(wanted)) = (extra_id, extra) {
        choose_commander_destination(&mut runner, P0, id, wanted);
    }

    Flood {
        runner,
        held,
        own,
        extra: extra_id,
        others,
    }
}

/// F1: four nontoken permanents earn the put, and the card put may be one just
/// returned.
#[test]
fn flood_of_tears_with_four_may_put_a_returned_card() {
    let mut game = flood(4, Extra::None);
    assert!(game.prompted(), "got {:?}", game.runner.state().waiting_for);
    let returned = game.own[0];
    assert_eq!(game.zone(returned), Zone::Hand);
    game.runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the put");
    game.runner
        .act(GameAction::SelectCards {
            cards: vec![returned],
        })
        .expect("choose a card that was just returned");
    assert_eq!(game.zone(returned), Zone::Battlefield);
}

/// F2: a returned token is not a nontoken permanent.
#[test]
fn flood_of_tears_does_not_count_a_token() {
    flood(3, Extra::Token).assert_returned_without_put();
}

/// F3a / F3b: "you control", read as each permanent left the battlefield
/// (CR 608.2h), not who owns the card.
#[test]
fn flood_of_tears_counts_by_controller_not_owner() {
    let stolen = flood(3, Extra::Stolen);
    assert!(stolen.prompted());
    let id = stolen.extra.expect("stolen creature");
    assert!(stolen.runner.state().players[1].hand.contains(&id));

    flood(3, Extra::GivenAway).assert_returned_without_put();
}

/// F4: a permanent exiled instead of returned still counts (ruling).
#[test]
fn flood_of_tears_counts_a_redirected_permanent() {
    let game = flood(3, Extra::Unearthed);
    let zombie = game.extra.expect("Dregscape Zombie");
    assert_eq!(game.zone(zombie), Zone::Exile);
    assert!(game.prompted(), "got {:?}", game.runner.state().waiting_for);
}

/// F5: the whole return counts across a commander's replacement choice,
/// whichever zone the owner picks.
#[test]
fn flood_of_tears_counts_every_member_across_a_commander_pause() {
    for (wanted, zone) in [(TO_COMMAND, Zone::Command), (TO_HAND, Zone::Hand)] {
        let game = flood(3, Extra::Commander(wanted));
        assert_eq!(game.zone(game.extra.expect("commander")), zone);
        assert!(
            game.prompted(),
            "{wanted}: got {:?}",
            game.runner.state().waiting_for
        );
    }
}

/// F6: three permanents do not reach four, paused or not.
#[test]
fn flood_of_tears_with_three_across_a_commander_pause_has_no_put() {
    for wanted in [TO_COMMAND, TO_HAND] {
        flood(2, Extra::Commander(wanted)).assert_returned_without_put();
    }
}

/// A Long Rest scenario: life 5, `lands` Forests, `spells` copies of Long Rest,
/// and graveyard cards with mana values 1 through 8.
fn long_rest(
    mut scenario: GameScenario,
    lands: usize,
    spells: usize,
    commander_first: bool,
) -> (GameRunner, Vec<ObjectId>, Vec<ObjectId>) {
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 5);
    let spells: Vec<ObjectId> = (0..spells)
        .map(|_| {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Long Rest", false, LONG_REST)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![
                        ManaCostShard::X,
                        ManaCostShard::Green,
                        ManaCostShard::Green,
                        ManaCostShard::Green,
                    ],
                    generic: 0,
                })
                .id()
        })
        .collect();
    for _ in 0..lands {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let cards: Vec<ObjectId> = (1..=8)
        .map(|mana_value| {
            let mut card =
                scenario.add_creature_to_graveyard(P0, &format!("Card {mana_value}"), 1, 1);
            card.with_mana_cost(ManaCost::Cost {
                shards: vec![],
                generic: mana_value,
            });
            if commander_first && mana_value == 1 {
                card.commander();
            }
            card.id()
        })
        .collect();
    let mut runner = scenario.build();
    if commander_first {
        // CR 903.9a: its owner already chose to leave it in the graveyard.
        runner
            .state_mut()
            .commander_declined_zone_return
            .insert(cards[0]);
    }
    (runner, spells, cards)
}

fn life(runner: &GameRunner) -> i32 {
    runner.state().players[0].life
}

fn arrived(runner: &GameRunner, cards: &[ObjectId]) -> usize {
    cards
        .iter()
        .filter(|id| runner.state().objects[*id].zone == Zone::Hand)
        .count()
}

/// L1 / L2: eight returned cards reset the life total, seven do not.
#[test]
fn long_rest_resets_life_only_for_eight_returned_cards() {
    for (x, expected_life) in [(8, 20), (7, 5)] {
        let (mut runner, spells, cards) =
            long_rest(GameScenario::new_n_player(3, 42), x + 3, 1, false);
        runner
            .cast(spells[0])
            .x(x as u32)
            .target_objects(&cards[..x])
            .resolve();
        assert_eq!(arrived(&runner, &cards), x);
        assert_eq!(life(&runner), expected_life, "X = {x}");
        assert_eq!(runner.state().objects[&spells[0]].zone, Zone::Exile);
    }
}

/// L3: with X = 0 nothing was returned, and an earlier Long Rest's eight cards
/// are not read.
#[test]
fn long_rest_for_zero_ignores_an_earlier_return() {
    let (mut runner, spells, cards) = long_rest(GameScenario::new_n_player(3, 42), 14, 2, false);
    runner.cast(spells[0]).x(8).target_objects(&cards).resolve();
    assert_eq!(life(&runner), 20);
    runner.state_mut().players[0].life = 5;

    let outcome = runner.cast(spells[1]).x(0).resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(life(&runner), 5);
    assert_eq!(outcome.zone_of(spells[1]), Zone::Exile);
}

/// L4: a target that left the graveyard in response is not returned.
#[test]
fn long_rest_does_not_count_a_target_lost_in_response() {
    let (mut runner, spells, cards) = long_rest(GameScenario::new_n_player(3, 42), 11, 1, false);
    let mut commit = runner.cast(spells[0]).x(8).target_objects(&cards).commit();
    move_to_zone(commit.state_mut(), cards[0], Zone::Exile, &mut Vec::new());
    commit.resolve();

    assert_eq!(arrived(&runner, &cards), 7);
    assert_eq!(life(&runner), 5);
}

/// L5a (preservation) / L5b: across a commander's CR 903.9b choice, the cards
/// moved after the pause are counted, and a commander sent to the command zone
/// was not returned to hand (CR 614.6).
#[test]
fn long_rest_counts_arrivals_across_a_commander_pause() {
    for (wanted, expected_arrivals, expected_life) in [(TO_HAND, 8, 40), (TO_COMMAND, 7, 5)] {
        let (mut runner, spells, cards) = long_rest(
            GameScenario::new_with_format(FormatConfig::commander(), 3, 42),
            11,
            1,
            true,
        );
        runner.cast(spells[0]).x(8).target_objects(&cards).resolve();
        choose_commander_destination(&mut runner, P0, cards[0], wanted);

        assert_eq!(arrived(&runner, &cards), expected_arrivals, "{wanted}");
        assert_eq!(life(&runner), expected_life, "{wanted}");
        assert_eq!(runner.state().objects[&spells[0]].zone, Zone::Exile);
    }
}

/// An opponent's commander sent to the command zone was still a creature
/// returned this way.
#[test]
fn faerie_slumber_party_counts_an_opponent_whose_commander_was_redirected() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Faerie Slumber Party", false, FAERIE_SLUMBER_PARTY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 4,
        })
        .id();
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let commander = scenario
        .add_creature(P1, "Commander", 2, 2)
        .commander()
        .id();
    let mut runner = scenario.build();

    runner.cast(spell).resolve();
    choose_commander_destination(&mut runner, P1, commander, TO_COMMAND);

    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    let faeries = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let object = &runner.state().objects[*id];
            object.is_token && object.name == "Faerie Token" && object.controller == P0
        })
        .count();
    assert_eq!(faeries, 2);
}
