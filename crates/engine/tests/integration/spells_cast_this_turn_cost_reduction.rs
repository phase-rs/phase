//! Spells cast this turn, counted for a cost reduction or by a card that reads the same history,
//! including casts by a player who has since left the game.
//!
//! - Thrasta, Tempest's Roar {10}{G}{G}: "This spell costs {3} less to cast for each other spell
//!   cast this turn."
//! - Delightful Discovery {4}{U}: "This spell costs {1} less to cast for each spell your opponents
//!   have cast this turn."
//! - Mindbreak Trap and Ertai's Scorn {1}{U}{U} ask whether one opponent cast enough spells.
//! - Storm Entity, Veil of Summer and Because I Have Willed It read the same history when they
//!   enter, resolve and trigger.
//!
//! CR 601.2f determines the total cost before CR 601.2i makes the spell cast, so a spell never
//! counts itself. CR 800.4i: an effect can find the actions of a player who has left the game.
//!
//! Every cost is checked twice on identical boards: the cast is refused with too little mana, then
//! accepted with exactly the derived cost, which empties the pool.

use engine::database::card_db::CardDatabase;
use engine::game::casting::display_spell_cost;
use engine::game::deck_loading::create_scheme_deck_card;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType::{Blue, Colorless, Green, Red};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const THRASTA: &str = "Thrasta, Tempest's Roar";
const DISCOVERY: &str = "Delightful Discovery";
const MINDBREAK: &str = "Mindbreak Trap";
const SCORN: &str = "Ertai's Scorn";
const SCHEME: &str = "Because I Have Willed It";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("card db")
}

fn face(name: &str) -> &'static CardFace {
    db().get_face_by_name(name)
        .unwrap_or_else(|| panic!("{name} is in the card database"))
}

fn oracle_text(name: &str) -> &'static str {
    face(name).oracle_text.as_deref().expect("rules text")
}

/// A game in progress. P0 holds Thrasta, Delightful Discovery and four Memnites; every other
/// player holds five Shocks.
struct Table {
    runner: GameRunner,
    thrasta: ObjectId,
    discovery: ObjectId,
    memnites: Vec<ObjectId>,
    /// Indexed by seat; P0's is empty.
    shocks: Vec<Vec<ObjectId>>,
}

/// Seats `players` at `scenario`, with `stage` adding whatever else the row needs.
///
/// The two cards whose cost line is under test are parsed here from their printed text; the card
/// fixture stores an earlier parse, which would hide a parser regression.
fn table<T>(
    mut scenario: GameScenario,
    players: u8,
    stage: impl FnOnce(&mut GameScenario) -> T,
) -> (Table, T) {
    let thrasta = scenario
        .add_creature_to_hand(P0, THRASTA, 7, 7)
        .as_legendary()
        .with_mana_cost(face(THRASTA).mana_cost.clone())
        .from_oracle_text_with_keywords(
            &["Trample", "Haste", "Trample over planeswalkers"],
            oracle_text(THRASTA),
        )
        .id();
    let discovery = scenario
        .add_spell_to_hand(P0, DISCOVERY, true)
        .with_mana_cost(face(DISCOVERY).mana_cost.clone())
        .from_oracle_text(oracle_text(DISCOVERY))
        .id();
    let memnites = (0..4)
        .map(|_| scenario.add_real_card(P0, "Memnite", Zone::Hand, db()))
        .collect();
    let shocks = (0..players)
        .map(|seat| {
            let count = if seat == 0 { 0 } else { 5 };
            (0..count)
                .map(|_| scenario.add_real_card(PlayerId(seat), "Shock", Zone::Hand, db()))
                .collect()
        })
        .collect();
    for seat in 0..players {
        scenario.with_library_top(PlayerId(seat), &["Filler"; 8]);
    }
    let staged = stage(&mut scenario);
    let table = Table {
        runner: scenario.build(),
        thrasta,
        discovery,
        memnites,
        shocks,
    };
    (table, staged)
}

/// A free-for-all in P0's precombat main phase.
fn free_for_all(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// [`free_for_all`] with nothing staged beyond the usual hands.
fn plain_table(players: u8) -> Table {
    table(free_for_all(players), players, |_| ()).0
}

fn fund(runner: &mut GameRunner, player: PlayerId, mana: &[(ManaType, usize)]) {
    let pool = &mut runner.state_mut().players[player.0 as usize].mana_pool;
    for &(color, count) in mana {
        for _ in 0..count {
            pool.add(ManaUnit::new(color, ObjectId(0), false, vec![]));
        }
    }
}

/// Passes priority one player at a time until `who` holds it; stops short of everyone passing.
fn give_priority(runner: &mut GameRunner, who: PlayerId) {
    for _ in 0..runner.state().players.len() {
        if runner.state().waiting_for == (WaitingFor::Priority { player: who }) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!(
        "{who:?} never got priority: {:?}",
        runner.state().waiting_for
    );
}

/// Plays on, with no attacks, until a priority window in `phase` of `active`'s turn.
fn play_to(runner: &mut GameRunner, active: PlayerId, phase: Phase) {
    for _ in 0..200 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. }
                if state.active_player == active && state.phase == phase =>
            {
                return;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            // CR 121.2d + CR 805.6a: a team sharing a turn chooses the order of its draws.
            WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                }
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt while advancing: {other:?}"),
        };
        runner.act(action).expect("play on");
    }
    panic!("never reached {phase:?} of {active:?}'s turn");
}

/// CR 104.3a + CR 800.4i: `who` leaves the game, and their `casts` stay on record.
fn concede(runner: &mut GameRunner, who: PlayerId, casts: usize) {
    runner
        .act(GameAction::Concede { player_id: who })
        .expect("concede");
    let state = runner.state();
    assert!(state.players[who.0 as usize].is_eliminated);
    assert_eq!(state.spells_cast_this_turn_by_player[&who].len(), casts);
}

impl Table {
    /// P0 casts `count` Memnites, which resolve.
    fn cast_memnites(&mut self, count: usize) {
        for _ in 0..count {
            let memnite = self.memnites.pop().expect("a Memnite in hand");
            give_priority(&mut self.runner, P0);
            self.runner
                .cast(memnite)
                .resolve()
                .assert_zone(&[memnite], Zone::Battlefield);
        }
    }

    /// `who` casts `count` Shocks at P0, which resolve.
    fn cast_shocks(&mut self, who: PlayerId, count: usize) {
        for _ in 0..count {
            let shock = self.shocks[who.0 as usize].pop().expect("a Shock in hand");
            give_priority(&mut self.runner, who);
            fund(&mut self.runner, who, &[(Red, 1)]);
            self.runner
                .cast(shock)
                .target_player(P0)
                .resolve()
                .assert_zone(&[shock], Zone::Graveyard);
        }
    }

    /// P1 casts a Shock at P0 and it resolves. Returns every target the engine offered for it.
    fn shock_targets_offered_to_p1(&mut self) -> Vec<TargetRef> {
        let shock = self.shocks[1].pop().expect("a Shock in hand");
        give_priority(&mut self.runner, P1);
        fund(&mut self.runner, P1, &[(Red, 1)]);
        let card_id = self.runner.state().objects[&shock].card_id;
        self.runner
            .act(GameAction::CastSpell {
                object_id: shock,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("announce Shock");
        let WaitingFor::TargetSelection { target_slots, .. } = &self.runner.state().waiting_for
        else {
            panic!("Shock must ask for a target");
        };
        let offered = target_slots[0].legal_targets.clone();
        self.runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect("target P0");
        self.runner.advance_until_stack_empty();
        assert_eq!(self.runner.state().objects[&shock].zone, Zone::Graveyard);
        offered
    }
}

/// P0's spell on `board` costs exactly `cost`: refused with `short` in the pool, then cast on a
/// fresh board with `exact`, leaving the pool empty.
fn assert_cost(
    board: impl Fn() -> (GameRunner, ObjectId),
    cost: ManaCost,
    short: &[(ManaType, usize)],
    exact: &[(ManaType, usize)],
) -> (ObjectId, CastOutcome) {
    let ready = |mana| {
        let (mut runner, spell) = board();
        give_priority(&mut runner, P0);
        assert_eq!(
            display_spell_cost(runner.state(), P0, spell),
            Some(cost.clone())
        );
        fund(&mut runner, P0, mana);
        (runner, spell)
    };

    let (mut runner, spell) = ready(short);
    assert!(
        runner.cast(spell).try_resolve().is_err(),
        "{short:?} must not pay {cost:?}"
    );

    let (mut runner, spell) = ready(exact);
    let outcome = runner
        .cast(spell)
        .try_resolve()
        .unwrap_or_else(|error| panic!("{exact:?} must pay {cost:?}: {error:?}"));
    assert_eq!(outcome.mana_pool_total(P0), 0);
    (spell, outcome)
}

fn thrasta_cost(generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        generic,
    }
}

/// Thrasta costs {`generic`}{G}{G}, one mana less is refused, and it enters.
fn assert_thrasta_costs(generic: usize, board: impl Fn() -> Table) {
    let (thrasta, outcome) = assert_cost(
        || {
            let table = board();
            (table.runner, table.thrasta)
        },
        thrasta_cost(generic as u32),
        &[(Green, 2), (Colorless, generic - 1)],
        &[(Green, 2), (Colorless, generic)],
    );
    outcome.assert_zone(&[thrasta], Zone::Battlefield);
}

/// Delightful Discovery costs {`generic`}{U}, `short` is refused, and it scries 2, then draws two
/// cards.
fn assert_discovery_costs(generic: usize, short: &[(ManaType, usize)], board: impl Fn() -> Table) {
    let (discovery, outcome) = assert_cost(
        || {
            let table = board();
            (table.runner, table.discovery)
        },
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: generic as u32,
        },
        short,
        &[(Blue, 1), (Colorless, generic)],
    );
    outcome.assert_zone(&[discovery], Zone::Graveyard);
    outcome.assert_hand_drawn(P0, 2);

    // CR 608.2c + CR 701.22a: the instructions are followed in order, so P0 looks at two cards
    // before either draw. The cast driver keeps both on top, so only the events show the scry.
    let steps: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::Scry,
                look_count,
                ..
            } if *player_id == P0 => Some(("scry", *look_count)),
            GameEvent::CardDrawn { player_id, .. } if *player_id == P0 => Some(("draw", None)),
            _ => None,
        })
        .collect();
    assert_eq!(steps, [("scry", Some(2)), ("draw", None), ("draw", None)]);
}

// ===== Thrasta, Tempest's Roar =====

/// CR 601.2f: with no other spell cast, Thrasta costs its full {10}{G}{G}.
#[test]
fn thrasta_costs_full_price_when_no_other_spell_was_cast() {
    assert_thrasta_costs(10, || plain_table(2));
}

/// CR 601.2f + CR 601.2i: one other spell takes off {3}.
#[test]
fn thrasta_counts_its_controllers_other_spell() {
    assert_thrasta_costs(7, || {
        let mut table = plain_table(2);
        table.cast_memnites(1);
        table
    });
}

/// "Each other spell" includes an opponent's.
#[test]
fn thrasta_counts_an_opponents_spell() {
    assert_thrasta_costs(7, || {
        let mut table = plain_table(2);
        table.cast_shocks(P1, 1);
        table
    });
}

/// CR 118.7a: four spells take off {12}, which removes all of the {10} and none of the {G}{G}.
#[test]
fn thrasta_reduction_stops_at_its_colored_mana() {
    let (thrasta, outcome) = assert_cost(
        || {
            let mut table = plain_table(2);
            table.cast_memnites(4);
            (table.runner, table.thrasta)
        },
        thrasta_cost(0),
        &[(Green, 1), (Colorless, 5)],
        &[(Green, 2)],
    );
    outcome.assert_zone(&[thrasta], Zone::Battlefield);
}

/// CR 400.7: a Thrasta returned to hand by Remand and cast again counts both its own earlier cast
/// and Remand.
#[test]
fn recast_thrasta_counts_its_earlier_cast() {
    assert_thrasta_costs(4, || {
        let (mut table, remand) = table(free_for_all(2), 2, |scenario| {
            scenario.add_real_card(P0, "Remand", Zone::Hand, db())
        });
        let (runner, thrasta) = (&mut table.runner, table.thrasta);
        fund(runner, P0, &[(Green, 2), (Colorless, 10)]);
        runner.cast(thrasta).commit();
        fund(runner, P0, &[(Blue, 1), (Colorless, 1)]);
        runner
            .cast(remand)
            .target_object(thrasta)
            .resolve()
            .assert_zone(&[thrasta], Zone::Hand);
        table
    });
}

/// Issue #9115: the reduction covers "this turn" only. A spell cast on P0's last turn no longer
/// counts on the next one.
#[test]
fn thrasta_reduction_ends_with_the_turn() {
    assert_thrasta_costs(10, || {
        let mut table = plain_table(2);
        table.cast_memnites(1);
        // Reach guard: the Memnite did count while its turn lasted.
        assert_eq!(
            display_spell_cost(table.runner.state(), P0, table.thrasta),
            Some(thrasta_cost(7))
        );
        play_to(&mut table.runner, P1, Phase::PreCombatMain);
        play_to(&mut table.runner, P0, Phase::PreCombatMain);
        table
    });
}

/// CR 800.4i: a spell still counts after the player who cast it has left the game.
#[test]
fn thrasta_counts_a_departed_players_spell() {
    assert_thrasta_costs(7, || {
        let mut table = plain_table(3);
        table.cast_shocks(P2, 1);
        concede(&mut table.runner, P2, 1);
        table
    });
}

/// CR 702.11b: once cast, Thrasta has hexproof only on the turn it entered. P0 is a legal target
/// for P1's Shock both times, so the prompt itself is live.
#[test]
fn thrasta_has_hexproof_only_the_turn_it_enters() {
    let mut table = plain_table(2);
    let thrasta = TargetRef::Object(table.thrasta);
    fund(&mut table.runner, P0, &[(Green, 2), (Colorless, 10)]);
    table
        .runner
        .cast(table.thrasta)
        .resolve()
        .assert_zone(&[table.thrasta], Zone::Battlefield);

    let this_turn = table.shock_targets_offered_to_p1();
    assert!(this_turn.contains(&TargetRef::Player(P0)));
    assert!(!this_turn.contains(&thrasta), "{this_turn:?}");

    play_to(&mut table.runner, P1, Phase::PreCombatMain);
    let next_turn = table.shock_targets_offered_to_p1();
    assert!(next_turn.contains(&TargetRef::Player(P0)));
    assert!(next_turn.contains(&thrasta), "{next_turn:?}");
}

// ===== Delightful Discovery =====

/// CR 109.5: only opponents' spells count; P0's own Memnite does not.
#[test]
fn delightful_discovery_counts_only_opponents_spells() {
    assert_discovery_costs(2, &[(Blue, 1), (Colorless, 1)], || {
        let mut table = plain_table(2);
        table.cast_memnites(1);
        table.cast_shocks(P1, 2);
        table
    });
}

/// CR 118.7a: five spells take off only the {4}; the {U} must still be paid.
#[test]
fn delightful_discovery_never_costs_less_than_its_blue_mana() {
    assert_discovery_costs(0, &[(Colorless, 5)], || {
        let mut table = plain_table(2);
        table.cast_shocks(P1, 5);
        table
    });
}

/// CR 800.4i: an opponent who has left the game counts with one who is still in it.
#[test]
fn delightful_discovery_counts_a_departed_opponents_spell() {
    assert_discovery_costs(2, &[(Blue, 1), (Colorless, 1)], || {
        let mut table = plain_table(3);
        table.cast_shocks(P2, 1);
        concede(&mut table.runner, P2, 1);
        table.cast_shocks(P1, 1);
        table
    });
}

// ===== "If an opponent cast N or more spells this turn" =====

#[derive(Clone, Copy, Debug)]
enum Departure {
    Stays,
    Concedes,
}

/// How many Shocks each opponent casts before P0 responds, and whether P2 then leaves the game.
struct OpponentCasts {
    p1: usize,
    p2: usize,
    p2_departure: Departure,
}

/// P0 casts `name` at its own Memnite with `mana` in its pool, taking an alternative cost if one is
/// offered. Returns where the Memnite went, or `None` if the cast was refused.
///
/// `name` is parsed here from its printed text, like the cards in [`table`]. An accepted cast must
/// empty the pool, so `mana` is its whole cost.
fn respond(name: &str, casts: &OpponentCasts, mana: &[(ManaType, usize)]) -> Option<Zone> {
    let (mut table, spell) = table(free_for_all(3), 3, |scenario| {
        scenario
            .add_spell_to_hand(P0, name, true)
            .with_mana_cost(face(name).mana_cost.clone())
            .from_oracle_text(oracle_text(name))
            .id()
    });
    table.cast_shocks(P2, casts.p2);
    if matches!(casts.p2_departure, Departure::Concedes) {
        concede(&mut table.runner, P2, casts.p2);
    }
    table.cast_shocks(P1, casts.p1);

    let memnite = table.memnites.pop().expect("a Memnite in hand");
    give_priority(&mut table.runner, P0);
    table.runner.cast(memnite).commit();
    fund(&mut table.runner, P0, mana);
    let outcome = table
        .runner
        .cast(spell)
        .target_object(memnite)
        .accept_optional()
        .try_resolve()
        .ok()?;
    assert_eq!(outcome.mana_pool_total(P0), 0);
    outcome.assert_zone(&[spell], Zone::Graveyard);
    Some(outcome.zone_of(memnite))
}

/// Mindbreak Trap's ruling: "a single opponent must cast three or more spells." Two from one and
/// one from another don't add up, whether or not the second has left the game.
#[test]
fn mindbreak_trap_does_not_add_opponents_spells_together() {
    for p2_departure in [Departure::Stays, Departure::Concedes] {
        let casts = OpponentCasts {
            p1: 2,
            p2: 1,
            p2_departure,
        };
        assert_eq!(respond(MINDBREAK, &casts, &[]), None, "{p2_departure:?}");
        // Reach guard: the same cast is legal for the printed {2}{U}{U}.
        assert_eq!(
            respond(MINDBREAK, &casts, &[(Blue, 2), (Colorless, 2)]),
            Some(Zone::Exile),
            "{p2_departure:?}"
        );
    }
}

/// CR 800.4i: three spells from one opponent make Mindbreak Trap cost {0} after they have left the
/// game.
#[test]
fn mindbreak_trap_is_free_after_a_departed_opponents_three_spells() {
    let casts = OpponentCasts {
        p1: 0,
        p2: 3,
        p2_departure: Departure::Concedes,
    };
    assert_eq!(respond(MINDBREAK, &casts, &[]), Some(Zone::Exile));
}

/// Ertai's Scorn: "This spell costs {U} less to cast if an opponent cast two or more spells this
/// turn." Two spells from one opponent take off {U}; one each from two opponents don't, whether or
/// not the second has left the game.
#[test]
fn ertais_scorn_costs_less_only_after_one_opponents_two_spells() {
    let reduced = [(Blue, 1), (Colorless, 1)];
    for p2_departure in [Departure::Stays, Departure::Concedes] {
        let one_each = OpponentCasts {
            p1: 1,
            p2: 1,
            p2_departure,
        };
        assert_eq!(
            respond(SCORN, &one_each, &reduced),
            None,
            "{p2_departure:?}"
        );
        assert_eq!(
            respond(SCORN, &one_each, &[(Blue, 2), (Colorless, 1)]),
            Some(Zone::Graveyard),
            "{p2_departure:?}"
        );
    }

    let two_from_one = OpponentCasts {
        p1: 2,
        p2: 0,
        p2_departure: Departure::Stays,
    };
    assert_eq!(
        respond(SCORN, &two_from_one, &reduced),
        Some(Zone::Graveyard)
    );
}

// ===== Other cards that read the same history =====

/// CR 800.4i: Storm Entity enters with a counter for a departed player's spell, and none for
/// itself.
#[test]
fn storm_entity_counts_a_departed_players_spell() {
    let (mut table, entity) = table(free_for_all(3), 3, |scenario| {
        scenario.add_real_card(P0, "Storm Entity", Zone::Hand, db())
    });
    table.cast_shocks(P2, 1);
    concede(&mut table.runner, P2, 1);
    give_priority(&mut table.runner, P0);
    fund(&mut table.runner, P0, &[(Red, 1), (Colorless, 1)]);
    table
        .runner
        .cast(entity)
        .resolve()
        .assert_counters(entity, CounterType::Plus1Plus1, 1);
}

/// P2 casts one spell and leaves, then P0 casts Veil of Summer. Returns how many cards it draws.
fn veil_draws_after(p2_casts_blue: bool) -> i64 {
    let (mut table, (veil, unsummon, memnite)) = table(free_for_all(3), 3, |scenario| {
        (
            scenario.add_real_card(P0, "Veil of Summer", Zone::Hand, db()),
            scenario.add_real_card(P2, "Unsummon", Zone::Hand, db()),
            scenario.add_real_card(P1, "Memnite", Zone::Battlefield, db()),
        )
    });
    if p2_casts_blue {
        give_priority(&mut table.runner, P2);
        fund(&mut table.runner, P2, &[(Blue, 1)]);
        table
            .runner
            .cast(unsummon)
            .target_object(memnite)
            .resolve()
            .assert_zone(&[memnite], Zone::Hand);
    } else {
        table.cast_shocks(P2, 1);
    }
    concede(&mut table.runner, P2, 1);
    give_priority(&mut table.runner, P0);
    fund(&mut table.runner, P0, &[(Green, 1)]);
    let outcome = table.runner.cast(veil).resolve();
    outcome.assert_zone(&[veil], Zone::Graveyard);
    outcome.hand_drawn(P0)
}

/// CR 800.4i: "if an opponent has cast a blue or black spell this turn" finds a departed opponent's
/// Unsummon, and still tests its color: their Shock draws nothing.
#[test]
fn veil_of_summer_sees_a_departed_opponents_blue_spell() {
    assert_eq!(veil_draws_after(true), 1);
    assert_eq!(veil_draws_after(false), 0);
}

/// In a four-player Archenemy game P0's scheme is face up. On the opposing team's turn P2 casts
/// `p2_casts` Shocks and leaves, then P1 casts one. Returns whether the scheme was abandoned at
/// that team's end step.
fn scheme_abandoned_after(p2_casts: usize) -> bool {
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    scenario.at_phase(Phase::Draw);
    let (mut table, ()) = table(scenario, 4, |_| ());
    let scheme = create_scheme_deck_card(table.runner.state_mut(), face(SCHEME), P0);
    table.runner.state_mut().archenemy = Some(P0);

    // CR 904.9: the archenemy's precombat main phase sets the scheme in motion.
    table.runner.advance_to_phase(Phase::PreCombatMain);
    assert!(table.runner.state().command_zone.contains(&scheme));
    assert!(!table.runner.state().objects[&scheme].face_down);

    play_to(&mut table.runner, P1, Phase::PreCombatMain);
    table.cast_shocks(P2, p2_casts);
    concede(&mut table.runner, P2, p2_casts);
    table.cast_shocks(P1, 1);
    play_to(&mut table.runner, P1, Phase::End);
    table.runner.advance_until_stack_empty();

    let state = table.runner.state();
    assert_eq!(state.phase, Phase::End);
    let abandoned = state.scheme_deck.contains(&scheme);
    assert_eq!(state.objects[&scheme].face_down, abandoned);
    assert_eq!(state.command_zone.contains(&scheme), !abandoned);
    abandoned
}

/// Because I Have Willed It: "if they cast four or more spells this turn, abandon this scheme."
/// Its rulings count the team's spells together, including those of an opponent who then left the
/// game (CR 800.4i).
#[test]
fn because_i_have_willed_it_counts_a_departed_opponents_spells() {
    assert!(scheme_abandoned_after(3), "three and one make four");
    assert!(!scheme_abandoned_after(2), "two and one make only three");
}
