//! A trigger that fires once for "one or more" objects and then moves "one of
//! them" / "one of those creatures" lets its controller choose exactly one of the
//! objects that caused it, as the ability resolves (CR 603.2c + CR 608.2d). The
//! choice is not a target (CR 115.10a), and an object that has left its zone, even
//! if it came back, is not one of them (CR 400.7).

use crate::support::{assert_complete, pass_until_prompt, restore, save, shared_card_db};
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, Effect, ResolvedAbility, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const GODSEND: &str = "Equipped creature gets +3/+3.\nWhenever equipped creature blocks or becomes blocked by one or more creatures, you may exile one of those creatures.\nYour opponents can't cast spells with the same name as a card exiled with Godsend.\nEquip {3}";
const GRAVE_REAVER: &str = "Flying\nWhenever this creature enters or attacks, mill three cards.\nWhenever one or more creature cards are put into your graveyard from your library, put one of them onto the battlefield.";
const RINOA: &str = "At the beginning of combat on your turn, creatures you control with flying get +1/+1 and gain vigilance until end of turn.\nWhenever one or more attacking creatures you control die, you may return one of them to the battlefield tapped under its owner's control with a flying counter on it. Do this only once each turn.";
const KAITO: &str = "Whenever one or more creatures you control deal combat damage to a player, you may return one of them to its owner's hand. If you do, you may activate loyalty abilities of Kaito twice this turn rather than only once.\n[+1]: Up to one target creature can't attack or block until your next turn.\n[0]: Draw a card.\n[−2]: Create a 2/2 colorless Drone artifact creature token with deathtouch and \"When this token leaves the battlefield, each opponent loses 2 life and you gain 2 life.\"";
const CONSPIRACY_THEORIST: &str = "Whenever this creature attacks, you may pay {1} and discard a card. If you do, draw a card.\nWhenever you discard one or more nonland cards, you may exile one of them from your graveyard. If you do, you may cast it this turn.";
const DESCENDANTS_FURY: &str = "Whenever one or more creatures you control deal combat damage to a player, you may sacrifice one of them. If you do, reveal cards from the top of your library until you reveal a creature card that shares a creature type with the sacrificed creature. Put that card onto the battlefield and the rest on the bottom of your library in a random order.";
const CANNIBALIZE: &str = "Choose two target creatures controlled by the same player. Exile one of those creatures and put two +1/+1 counters on the other.";
const PALACE_GUARD: &str = "This creature can block any number of creatures.";
const STRIONIC_RESONATOR: &str = "{2}, {T}: Copy target triggered ability you control. You may choose new targets for the copy. (A triggered ability uses the words \"when,\" \"whenever,\" or \"at.\")";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const MAGNETIC_THEFT: &str =
    "Attach target Equipment to target creature. (Control of the Equipment doesn't change.)";
const COFFIN_PURGE: &str = "Exile target card from a graveyard.\nFlashback {B} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const PULL_FROM_ETERNITY: &str = "Put target face-up exiled card into its owner's graveyard.";
const MURDER: &str = "Destroy target creature.";
const TOLARIAN_WINDS: &str = "Discard all the cards in your hand, then draw that many cards.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const PSYCHIC_INTRUSION: &str = "Target opponent reveals their hand. You choose a nonland card from that player's graveyard or hand and exile it. You may cast that card for as long as it remains exiled, and you may spend mana as though it were mana of any color to cast that spell.";
const BAMBOOZLE: &str = "Target player reveals the top four cards of their library. You choose two of those cards and put them into that player's graveyard. Put the rest on top of their library in any order.";
const SLIP_OUT_THE_BACK: &str = "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)";

fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    // A stocked library, so that no draw step ends the game.
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Filler A", "Filler B", "Filler C", "Filler D"]);
    }
    scenario
}

fn instant(scenario: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Pass priority (blocking with nothing) until `done`.
fn pass_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..60 {
        if done(runner) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("never reached: {:?}", runner.state().waiting_for);
}

/// Resolve the top object of the stack and nothing under it, even when resolving
/// it puts another object on the stack.
fn resolve_one(runner: &mut GameRunner) {
    let top = runner.state().stack.last().expect("a stack object").id;
    pass_until(runner, |r| {
        r.state().stack.iter().all(|entry| entry.id != top)
    });
}

fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, PlayerId)]) {
    pass_until(runner, |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    let attacks: Vec<_> = attacks
        .iter()
        .map(|(id, player)| (*id, AttackTarget::Player(*player)))
        .collect();
    runner.declare_attackers(&attacks).expect("attack");
}

/// `blocker` seat declares `blocks`; every other defending player blocks nothing.
fn block(runner: &mut GameRunner, seat: PlayerId, blocks: &[(ObjectId, ObjectId)]) {
    pass_until(runner, |r| {
        matches!(&r.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if *player == seat)
    });
    runner.declare_blockers(blocks).expect("blocks");
    pass_until(runner, |r| {
        matches!(r.state().waiting_for, WaitingFor::Priority { .. })
    });
}

/// The object targets bound to the triggered abilities of `source` on the stack,
/// top first.
fn bound_batches(runner: &GameRunner, source: ObjectId) -> Vec<Vec<ObjectId>> {
    runner
        .state()
        .stack
        .iter()
        .rev()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id, ability, ..
            } if *source_id == source => Some(sorted(ability.targets.iter().filter_map(
                |target| match target {
                    TargetRef::Object(id) => Some(*id),
                    TargetRef::Player(_) => None,
                },
            ))),
            _ => None,
        })
        .collect()
}

fn sorted(ids: impl IntoIterator<Item = ObjectId>) -> Vec<ObjectId> {
    let mut ids: Vec<_> = ids.into_iter().collect();
    ids.sort();
    ids
}

/// Resolve down to the "you may" offer and answer it.
fn answer_may(runner: &mut GameRunner, accept: bool) {
    pass_until_prompt(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected P0's offer, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answer the offer");
}

/// The open prompt asks P0 for exactly one of `pool`; answer with `pick`, which
/// must not be the first card offered.
fn pick_one(runner: &mut GameRunner, pool: &[ObjectId], pick: ObjectId) {
    pass_until_prompt(runner);
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a pick, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0, "the ability's controller chooses");
    assert_eq!((*count, *up_to), (1, false), "exactly one is chosen");
    assert_eq!(
        sorted(cards.iter().copied()),
        sorted(pool.iter().copied()),
        "the pool is the trigger's own objects"
    );
    assert_ne!(cards[0], pick, "the pick must differ from the first object");
    runner
        .act(GameAction::SelectCards { cards: vec![pick] })
        .expect("pick one");
}

// ---------------------------------------------------------------- Godsend

struct Godsend {
    runner: GameRunner,
    godsend: ObjectId,
    bearer: ObjectId,
    other_attacker: ObjectId,
    /// Bear, protected bear, cat: all block the bearer.
    blockers: [ObjectId; 3],
    /// Blocks `other_attacker`.
    elsewhere: ObjectId,
    /// Not in combat.
    idle: ObjectId,
    cloudshift: ObjectId,
    slip_out: ObjectId,
    unsummon: [ObjectId; 3],
    theft: ObjectId,
}

/// P0's equipped attacker is blocked by three of P1's creatures, one of them with
/// protection from white, and another attacker by a fourth. Godsend's trigger is
/// on the stack.
fn godsend_blocked_by_three() -> Godsend {
    godsend_blocked_by_three_owned_by([P1; 3])
}

/// The same board with the bearer's blockers, all controlled by P1, owned by
/// `owners`.
fn godsend_blocked_by_three_owned_by(owners: [PlayerId; 3]) -> Godsend {
    let mut scenario = three_players();
    let godsend = scenario
        .add_artifact_from_oracle(P0, "Godsend", GODSEND)
        .with_subtypes(vec!["Equipment"])
        .with_color(vec![ManaColor::White])
        .as_legendary()
        .id();
    let bearer = scenario.add_creature(P0, "Bearer", 2, 2).id();
    let other_attacker = scenario.add_creature(P0, "Other Attacker", 2, 2).id();
    let idle = scenario.add_creature(P0, "Idle", 1, 1).id();
    let blockers = [
        scenario
            .add_creature(owners[0], "Bear", 1, 1)
            .controlled_by(P1)
            .id(),
        scenario
            .add_creature(owners[1], "Protected Bear", 1, 1)
            .controlled_by(P1)
            .with_keyword(Keyword::Protection(ProtectionTarget::Color(
                ManaColor::White,
            )))
            .id(),
        scenario
            .add_creature(owners[2], "Cat", 1, 1)
            .controlled_by(P1)
            .id(),
    ];
    let elsewhere = scenario.add_creature(P1, "Elsewhere", 1, 1).id();
    let cloudshift = instant(&mut scenario, P1, "Cloudshift", CLOUDSHIFT);
    let slip_out = instant(&mut scenario, P1, "Slip Out the Back", SLIP_OUT_THE_BACK);
    let unsummon = [(); 3].map(|()| instant(&mut scenario, P0, "Unsummon", UNSUMMON));
    let theft = instant(&mut scenario, P0, "Magnetic Theft", MAGNETIC_THEFT);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), godsend, bearer);
    attack(&mut runner, &[(bearer, P1), (other_attacker, P1)]);
    block(
        &mut runner,
        P1,
        &[
            (blockers[0], bearer),
            (elsewhere, other_attacker),
            (blockers[1], bearer),
            (blockers[2], bearer),
        ],
    );
    // CR 603.2c: one trigger, however many creatures block.
    assert_eq!(runner.state().stack.len(), 1, "exactly one trigger");
    Godsend {
        runner,
        godsend,
        bearer,
        other_attacker,
        blockers,
        elsewhere,
        idle,
        cloudshift,
        slip_out,
        unsummon,
        theft,
    }
}

fn exiled_with(runner: &GameRunner, source: ObjectId) -> Vec<ObjectId> {
    runner
        .state()
        .exile_links
        .iter()
        .filter(|link| link.source_id == source)
        .map(|link| link.exiled_id)
        .collect()
}

/// G1 + G2: the controller exiles the blocker they choose. Protection does not
/// matter, the equipped creature and the creatures of another block are never
/// offered, and the card is exiled "with Godsend".
#[test]
fn godsend_exiles_the_chosen_blocker_of_the_equipped_creature() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    answer_may(runner, true);
    pick_one(runner, &board.blockers, board.blockers[1]);
    assert_eq!(zone(runner, board.blockers[1]), Zone::Exile);
    assert_eq!(exiled_with(runner, board.godsend), [board.blockers[1]]);
    for id in [
        board.bearer,
        board.other_attacker,
        board.blockers[0],
        board.blockers[2],
        board.elsewhere,
    ] {
        assert_eq!(zone(runner, id), Zone::Battlefield);
    }
    assert_complete(runner.state());
}

/// G3: the equipped creature blocks two attackers. The pool is the attackers it
/// blocks, and a creature P2 owns goes to exile as P2's card.
#[test]
fn godsend_on_a_blocker_offers_the_attackers_it_blocks() {
    let mut scenario = three_players();
    let godsend = scenario
        .add_artifact_from_oracle(P0, "Godsend", GODSEND)
        .with_subtypes(vec!["Equipment"])
        .id();
    let guard = scenario
        .add_creature_from_oracle(P0, "Palace Guard", 1, 4, PALACE_GUARD)
        .id();
    let own = scenario.add_creature(P1, "Own Attacker", 1, 1).id();
    let borrowed = scenario
        .add_creature(P2, "Borrowed Attacker", 1, 1)
        .controlled_by(P1)
        .id();
    let unblocked = scenario.add_creature(P1, "Unblocked", 1, 1).id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    attach_to(runner.state_mut(), godsend, guard);
    attack(&mut runner, &[(own, P0), (unblocked, P0), (borrowed, P0)]);
    block(&mut runner, P0, &[(guard, own), (guard, borrowed)]);
    answer_may(&mut runner, true);
    pick_one(&mut runner, &[own, borrowed], borrowed);
    assert_eq!(zone(&runner, borrowed), Zone::Exile);
    assert_eq!(runner.state().objects[&borrowed].owner, P2);
    for id in [guard, own, unblocked] {
        assert_eq!(zone(&runner, id), Zone::Battlefield);
    }
    assert_complete(runner.state());
}

/// G4: one blocker is blinked and one returned to hand in response. Only the
/// third can be found, so it is exiled without a second question.
#[test]
fn godsend_exiles_the_only_blocker_left_without_a_pick() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    runner
        .cast(board.unsummon[0])
        .target_objects(&[board.blockers[2]])
        .commit();
    runner.resolve_top();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner
        .cast(board.cloudshift)
        .target_objects(&[board.blockers[0]])
        .commit();
    runner.resolve_top();
    assert_eq!(
        zone(runner, board.blockers[0]),
        Zone::Battlefield,
        "blinked"
    );
    assert_eq!(zone(runner, board.blockers[2]), Zone::Hand);
    assert_eq!(runner.state().stack.len(), 1, "only the trigger is left");
    answer_may(runner, true);
    assert_eq!(zone(runner, board.blockers[1]), Zone::Exile);
    assert_eq!(zone(runner, board.blockers[0]), Zone::Battlefield);
    assert_eq!(zone(runner, board.bearer), Zone::Battlefield);
    assert_complete(runner.state());
}

/// G5: moving Godsend in response does not change which creatures caused the
/// trigger.
#[test]
fn godsend_moved_in_response_keeps_its_pool() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    runner
        .cast(board.theft)
        .target_objects(&[board.godsend, board.idle])
        .commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&board.idle].attachments,
        [board.godsend],
        "Godsend moved"
    );
    answer_may(runner, true);
    pick_one(runner, &board.blockers, board.blockers[2]);
    assert_eq!(zone(runner, board.blockers[2]), Zone::Exile);
    assert_complete(runner.state());
}

/// G7: the equipped creature is returned to hand in response. The blockers are
/// still the creatures that blocked it.
#[test]
fn godsend_works_after_the_equipped_creature_left() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    runner
        .cast(board.unsummon[0])
        .target_objects(&[board.bearer])
        .commit();
    runner.resolve_top();
    assert_eq!(zone(runner, board.bearer), Zone::Hand);
    answer_may(runner, true);
    pick_one(runner, &board.blockers, board.blockers[1]);
    assert_eq!(zone(runner, board.blockers[1]), Zone::Exile);
    assert_eq!(zone(runner, board.bearer), Zone::Hand);
    assert_complete(runner.state());
}

/// G6: the offer can be declined.
#[test]
fn godsend_can_be_declined() {
    let mut board = godsend_blocked_by_three();
    answer_may(&mut board.runner, false);
    for id in board.blockers.into_iter().chain([board.bearer]) {
        assert_eq!(zone(&board.runner, id), Zone::Battlefield);
    }
    assert_complete(board.runner.state());
}

/// G6: with every blocker gone there is nothing to offer (CR 608.2d), and the
/// equipped creature is not a substitute.
#[test]
fn godsend_offers_nothing_once_every_blocker_left() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    assert_eq!(
        bound_batches(runner, board.godsend),
        [sorted(board.blockers)],
        "reach: the trigger holds the three blockers"
    );
    for (spell, blocker) in board.unsummon.into_iter().zip(board.blockers) {
        runner.cast(spell).target_objects(&[blocker]).commit();
        runner.resolve_top();
    }
    pass_until_prompt(runner);
    assert_complete(runner.state());
    assert_eq!(zone(runner, board.bearer), Zone::Battlefield);
    assert!(exiled_with(runner, board.godsend).is_empty());
}

/// CR 702.26b: a blocker phased out in response is treated as though it doesn't
/// exist, so it is not offered, though it never left the battlefield.
#[test]
fn godsend_does_not_offer_a_phased_out_blocker() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    let [phased, second, third] = board.blockers;
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner
        .cast(board.slip_out)
        .target_objects(&[phased])
        .commit();
    runner.resolve_top();
    assert!(
        !runner.state().objects[&phased].is_phased_in(),
        "reach: phased out"
    );
    answer_may(runner, true);
    pick_one(runner, &[second, third], third);
    assert_eq!(zone(runner, third), Zone::Exile);
    assert_eq!(zone(runner, second), Zone::Battlefield);
    assert_eq!(zone(runner, phased), Zone::Battlefield);
    assert!(!runner.state().objects[&phased].is_phased_in());
    assert_complete(runner.state());
}

fn open_pool(runner: &GameRunner) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player: P0, cards, ..
        } => sorted(cards.iter().copied()),
        other => panic!("expected P0's pick, got {other:?}"),
    }
}

fn concede(runner: &mut GameRunner, player: PlayerId) {
    runner
        .act(GameAction::Concede { player_id: player })
        .expect("a player may concede at any time");
}

/// CR 800.4a + CR 608.2d: P2 leaves while the pick is open and takes the blocker
/// P2 owns along. The pick offers the other blockers, and still works.
#[test]
fn godsend_pick_drops_a_blocker_that_left_with_its_owner() {
    let mut board = godsend_blocked_by_three_owned_by([P2, P1, P1]);
    let runner = &mut board.runner;
    let [departed, second, third] = board.blockers;
    answer_may(runner, true);
    assert_eq!(open_pool(runner), sorted(board.blockers), "reach");
    concede(runner, P2);
    assert_ne!(zone(runner, departed), Zone::Battlefield, "reach");
    assert!(runner
        .act(GameAction::SelectCards {
            cards: vec![departed]
        })
        .is_err());
    pick_one(runner, &[second, third], third);
    assert_eq!(exiled_with(runner, board.godsend), [third]);
    assert_eq!(zone(runner, third), Zone::Exile);
    for id in [second, board.bearer] {
        assert_eq!(zone(runner, id), Zone::Battlefield);
    }
    assert_complete(runner.state());
}

/// CR 800.4a + CR 608.2d: with one blocker left, the open pick is offered again
/// with that blocker alone.
#[test]
fn godsend_pick_is_reoffered_with_the_only_blocker_left() {
    let mut board = godsend_blocked_by_three_owned_by([P2, P1, P2]);
    let runner = &mut board.runner;
    let left = board.blockers[1];
    answer_may(runner, true);
    concede(runner, P2);
    assert_eq!(open_pool(runner), [left]);
    runner
        .act(GameAction::SelectCards { cards: vec![left] })
        .expect("pick the only one");
    assert_eq!(exiled_with(runner, board.godsend), [left]);
    assert_complete(runner.state());
}

/// CR 800.4a + CR 609.3: P1 leaves with every blocker while the pick is open.
/// Nothing is exiled, in particular not Godsend or its bearer, and the game goes
/// on.
#[test]
fn godsend_pick_ends_when_every_blocker_left_with_its_owner() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    answer_may(runner, true);
    assert_eq!(open_pool(runner), sorted(board.blockers), "reach");
    concede(runner, P1);
    for id in board.blockers {
        assert_ne!(zone(runner, id), Zone::Battlefield, "reach");
    }
    assert_complete(runner.state());
    for id in [board.godsend, board.bearer, board.other_attacker] {
        assert_eq!(zone(runner, id), Zone::Battlefield);
    }
    assert_eq!(
        runner.state().objects[&board.bearer].attachments,
        [board.godsend]
    );
    assert!(exiled_with(runner, board.godsend).is_empty());
    pass_until(runner, |r| r.state().active_player == P2);
}

/// CR 608.2m + CR 800.4g + CR 800.4h: the choosing player leaves with every blocker
/// still there. The ability that started to resolve goes on: the next player in turn
/// order names who chooses instead, and the blocker that player chooses is exiled.
#[test]
fn godsend_pick_passes_to_a_substitute_when_its_chooser_left() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    answer_may(runner, true);
    assert_eq!(open_pool(runner), sorted(board.blockers), "reach");
    concede(runner, P0);
    let WaitingFor::ChooseFromZoneOpponentChooser {
        player: P1,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("P1 names who chooses, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*candidates, [P1, P2]);
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: P2 })
        .expect("any player still in the game can be named");
    let WaitingFor::ChooseFromZoneChoice {
        player: P2, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("P2 chooses, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(sorted(cards.iter().copied()), sorted(board.blockers));
    let [first, chosen, third] = board.blockers;
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("the substitute chooses a blocker");
    assert_complete(runner.state());
    assert_eq!(zone(runner, chosen), Zone::Exile);
    for id in [first, third] {
        assert_eq!(zone(runner, id), Zone::Battlefield);
    }
    pass_until(runner, |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P1, .. }
        )
    });
}

/// S1: a save made with the trigger on the stack, and one made at the open pick,
/// both keep the pool.
#[test]
fn godsend_pool_survives_a_save() {
    let mut board = godsend_blocked_by_three();
    let mut runner = GameRunner::from_state(restore(&save(&board.runner)).expect("restores"));
    answer_may(&mut runner, true);
    let mut runner = GameRunner::from_state(restore(&save(&runner)).expect("restores"));
    pick_one(&mut runner, &board.blockers, board.blockers[2]);
    assert_eq!(zone(&runner, board.blockers[2]), Zone::Exile);
    assert_complete(runner.state());
    // The original game is unaffected by the copy.
    answer_may(&mut board.runner, false);
}

/// S2: an ability saved in the shape written before the pick existed (a move of
/// the parent target, bound to the equipped creature) still resolves as it was
/// saved. This pins compatibility, not the card.
#[test]
fn godsend_trigger_saved_in_the_old_shape_still_resolves() {
    let mut board = godsend_blocked_by_three();
    let runner = &mut board.runner;
    let bearer = board.bearer;
    {
        let state = runner.state_mut();
        let mut entry = state.stack.pop_back().expect("the trigger");
        let StackEntryKind::TriggeredAbility { ability, .. } = &mut entry.kind else {
            panic!("a triggered ability");
        };
        let moved = ability.sub_ability.take().expect("the move");
        assert!(matches!(
            moved.effect,
            Effect::ChangeZone {
                target: TargetFilter::ParentTarget,
                ..
            }
        ));
        let mut old = ResolvedAbility::new(
            moved.effect,
            vec![TargetRef::Object(bearer)],
            ability.source_id,
            ability.controller,
        );
        old.kind = AbilityKind::Spell;
        old.optional = true;
        **ability = old;
        state.stack.push_back(entry);
    }
    let mut runner = GameRunner::from_state(restore(&save(runner)).expect("restores"));
    answer_may(&mut runner, true);
    assert_eq!(zone(&runner, bearer), Zone::Exile);
    assert_complete(runner.state());
}

// ---------------------------------------------------------------- Colossal Grave-Reaver

struct Reaver {
    runner: GameRunner,
    reaver: ObjectId,
    /// The milled creature cards, in library order.
    creatures: Vec<ObjectId>,
    land: ObjectId,
    purge: [ObjectId; 2],
    pull: ObjectId,
    resonator: ObjectId,
}

/// Colossal Grave-Reaver attacks and mills a creature card, a land and (when
/// `two`) another creature card. Its last ability is on the stack.
fn reaver_milled(two: bool) -> Reaver {
    let mut scenario = three_players();
    let reaver = scenario
        .add_creature_from_oracle(P0, "Colossal Grave-Reaver", 7, 6, GRAVE_REAVER)
        .id();
    let resonator = scenario
        .add_artifact_from_oracle(P0, "Strionic Resonator", STRIONIC_RESONATOR)
        .id();
    // Built bottom-up: the first card added ends third from the top.
    let second = if two {
        scenario
            .add_creature_to_library_top(P0, "Second", 4, 4)
            .id()
    } else {
        scenario.add_land_to_library_top(P0, "Another Land").id()
    };
    let land = scenario.add_land_to_library_top(P0, "Land").id();
    let first = scenario.add_creature_to_library_top(P0, "First", 2, 2).id();
    let purge = [(); 2].map(|()| instant(&mut scenario, P0, "Coffin Purge", COFFIN_PURGE));
    let pull = instant(&mut scenario, P0, "Pull from Eternity", PULL_FROM_ETERNITY);
    let mut runner = scenario.build();
    attack(&mut runner, &[(reaver, P1)]);
    assert_eq!(runner.state().stack.len(), 1, "the mill trigger");
    resolve_one(&mut runner);
    let mut creatures = vec![first];
    if two {
        creatures.push(second);
    }
    for id in [first, land, second] {
        assert_eq!(zone(&runner, id), Zone::Graveyard, "reach: milled");
    }
    // CR 603.2c: the cards are milled at once, so the ability triggers once.
    assert_eq!(runner.state().stack.len(), 1, "exactly one trigger");
    runner.state_mut().players[0].mana_pool = Default::default();
    Reaver {
        runner,
        reaver,
        creatures,
        land,
        purge,
        pull,
        resonator,
    }
}

/// R1: the controller chooses which milled creature card enters.
#[test]
fn grave_reaver_puts_the_chosen_milled_creature_onto_the_battlefield() {
    let mut board = reaver_milled(true);
    let runner = &mut board.runner;
    let [first, second] = board.creatures[..] else {
        panic!("two creature cards");
    };
    pick_one(runner, &[first, second], second);
    assert_eq!(zone(runner, second), Zone::Battlefield);
    assert_eq!(runner.state().objects[&second].controller, P0);
    assert_eq!(zone(runner, first), Zone::Graveyard);
    assert_eq!(zone(runner, board.land), Zone::Graveyard);
    assert_complete(runner.state());
}

/// R2 (control): one creature card enters with no question.
#[test]
fn grave_reaver_with_one_milled_creature_asks_nothing() {
    let mut board = reaver_milled(false);
    pass_until_prompt(&mut board.runner);
    assert_complete(board.runner.state());
    assert_eq!(zone(&board.runner, board.creatures[0]), Zone::Battlefield);
}

/// R3: a card that left the graveyard and came back is a new object (CR 400.7).
#[test]
fn grave_reaver_does_not_find_a_card_that_left_and_returned() {
    let mut board = reaver_milled(true);
    let runner = &mut board.runner;
    let [first, second] = board.creatures[..] else {
        panic!("two creature cards");
    };
    runner
        .cast(board.purge[0])
        .target_objects(&[first])
        .commit();
    runner.resolve_top();
    assert_eq!(zone(runner, first), Zone::Exile);
    runner.cast(board.pull).target_objects(&[first]).commit();
    runner.resolve_top();
    assert_eq!(zone(runner, first), Zone::Graveyard, "returned");
    pass_until_prompt(runner);
    assert_complete(runner.state());
    assert_eq!(zone(runner, first), Zone::Graveyard);
    assert_eq!(zone(runner, second), Zone::Battlefield);
}

/// R4: with both cards gone the ability does nothing (CR 609.3).
#[test]
fn grave_reaver_does_nothing_when_every_card_left() {
    let mut board = reaver_milled(true);
    let runner = &mut board.runner;
    assert_eq!(
        bound_batches(runner, board.reaver),
        [sorted(board.creatures.iter().copied())],
        "reach: the trigger holds both creature cards"
    );
    for (spell, card) in board.purge.into_iter().zip(board.creatures.clone()) {
        runner.cast(spell).target_objects(&[card]).commit();
        runner.resolve_top();
    }
    pass_until_prompt(runner);
    assert_complete(runner.state());
    for card in &board.creatures {
        assert_eq!(zone(runner, *card), Zone::Exile);
    }
    assert_eq!(zone(runner, board.reaver), Zone::Battlefield);
}

/// D1: a copy of the trigger holds the same batch and makes its own choice; the
/// original then has one card left.
#[test]
fn each_copy_of_the_trigger_makes_its_own_pick() {
    let mut board = reaver_milled(true);
    let runner = &mut board.runner;
    let [first, second] = board.creatures[..] else {
        panic!("two creature cards");
    };
    for _ in 0..2 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let trigger = runner.state().stack.last().expect("the trigger").id;
    runner
        .activate(board.resonator, 0)
        .target_object(trigger)
        .resolve();
    if runner.state().stack.len() == 2 && bound_batches(runner, board.reaver).len() == 1 {
        runner.resolve_top();
    }
    pick_one(runner, &[first, second], second);
    pass_until_prompt(runner);
    assert_complete(runner.state());
    assert_eq!(zone(runner, second), Zone::Battlefield);
    assert_eq!(zone(runner, first), Zone::Battlefield);
}

// ---------------------------------------------------------------- Rinoa, Angel Wing

struct Rinoa {
    runner: GameRunner,
    rinoa: ObjectId,
    own: ObjectId,
    borrowed: ObjectId,
}

/// Rinoa and two other P0 attackers, one of them owned by P2, die together in
/// combat. Rinoa's trigger is on the stack.
fn rinoa_batch_dies() -> Rinoa {
    let mut scenario = three_players();
    let own = scenario.add_creature(P0, "Own Attacker", 1, 1).id();
    let rinoa = scenario
        .add_creature_from_oracle(P0, "Rinoa, Angel Wing", 2, 4, RINOA)
        .as_legendary()
        .id();
    let borrowed = scenario
        .add_creature(P2, "Borrowed Attacker", 1, 1)
        .controlled_by(P0)
        .id();
    let walls = [(); 3].map(|()| scenario.add_creature(P1, "Giant", 9, 9).id());
    let mut runner = scenario.build();
    attack(&mut runner, &[(own, P1), (rinoa, P1), (borrowed, P1)]);
    block(
        &mut runner,
        P1,
        &[(walls[0], own), (walls[1], rinoa), (walls[2], borrowed)],
    );
    pass_until(&mut runner, |r| !r.state().stack.is_empty());
    for id in [own, rinoa, borrowed] {
        assert_eq!(zone(&runner, id), Zone::Graveyard, "reach: died");
    }
    assert_eq!(runner.state().stack.len(), 1, "exactly one trigger");
    Rinoa {
        runner,
        rinoa,
        own,
        borrowed,
    }
}

fn flying_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Keyword(KeywordKind::Flying))
        .copied()
        .unwrap_or(0)
}

/// W1: the chosen creature returns tapped, under its owner's control, with a
/// flying counter.
#[test]
fn rinoa_returns_the_chosen_creature_under_its_owners_control() {
    let mut board = rinoa_batch_dies();
    let runner = &mut board.runner;
    answer_may(runner, true);
    pick_one(
        runner,
        &[board.own, board.rinoa, board.borrowed],
        board.borrowed,
    );
    let returned = &runner.state().objects[&board.borrowed];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(returned.controller, P2, "its owner controls it");
    assert!(returned.tapped);
    assert_eq!(flying_counters(runner, board.borrowed), 1);
    assert_eq!(zone(runner, board.own), Zone::Graveyard);
    assert_eq!(zone(runner, board.rinoa), Zone::Graveyard);
    assert_complete(runner.state());
}

/// W2: Rinoa is one of the creatures that died with her.
#[test]
fn rinoa_can_return_herself() {
    let mut board = rinoa_batch_dies();
    let runner = &mut board.runner;
    answer_may(runner, true);
    pick_one(
        runner,
        &[board.own, board.rinoa, board.borrowed],
        board.rinoa,
    );
    let returned = &runner.state().objects[&board.rinoa];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(returned.controller, P0);
    assert!(returned.tapped);
    assert_eq!(flying_counters(runner, board.rinoa), 1);
    assert_complete(runner.state());
}

/// W3: a token that died is not a card in the graveyard, whichever of the two
/// was recorded first.
#[test]
fn rinoa_never_offers_a_dead_token() {
    for token_first in [true, false] {
        let mut scenario = three_players();
        scenario
            .add_creature_from_oracle(P0, "Rinoa, Angel Wing", 2, 4, RINOA)
            .as_legendary();
        let pair = [
            scenario.add_creature(P0, "Attacker A", 1, 1).id(),
            scenario.add_creature(P0, "Attacker B", 1, 1).id(),
        ];
        let (token, card) = if token_first {
            (pair[0], pair[1])
        } else {
            (pair[1], pair[0])
        };
        let walls = [(); 2].map(|()| scenario.add_creature(P1, "Giant", 9, 9).id());
        let mut runner = scenario.build();
        runner.state_mut().objects.get_mut(&token).unwrap().is_token = true;
        attack(&mut runner, &[(pair[0], P1), (pair[1], P1)]);
        block(&mut runner, P1, &[(walls[0], pair[0]), (walls[1], pair[1])]);
        pass_until(&mut runner, |r| !r.state().stack.is_empty());
        answer_may(&mut runner, true);
        assert_complete(runner.state());
        assert_eq!(zone(&runner, card), Zone::Battlefield);
        assert!(!runner.state().battlefield.contains(&token));
    }
}

/// W4 (control): declining leaves "only once each turn" unspent; accepting spends
/// it.
#[test]
fn rinoa_is_limited_by_the_return_not_by_the_trigger() {
    for accept_first in [false, true] {
        let mut scenario = three_players();
        scenario
            .add_creature_from_oracle(P0, "Rinoa, Angel Wing", 2, 4, RINOA)
            .as_legendary();
        let attackers = ["A", "B"].map(|name| scenario.add_creature(P0, name, 1, 1).id());
        let murders = [(); 2].map(|()| instant(&mut scenario, P0, "Murder", MURDER));
        let mut runner = scenario.build();
        attack(&mut runner, &[(attackers[0], P1), (attackers[1], P1)]);
        runner
            .cast(murders[0])
            .target_objects(&[attackers[0]])
            .commit();
        runner.resolve_top();
        answer_may(&mut runner, accept_first);
        assert_complete(runner.state());
        runner
            .cast(murders[1])
            .target_objects(&[attackers[1]])
            .commit();
        runner.resolve_top();
        if accept_first {
            pass_until_prompt(&mut runner);
        } else {
            answer_may(&mut runner, true);
        }
        assert_complete(runner.state());
        let back = |id| zone(&runner, id) == Zone::Battlefield;
        assert_eq!(back(attackers[0]), accept_first);
        assert_eq!(back(attackers[1]), !accept_first);
    }
}

// ---------------------------------------------------------------- Kaito, Dancing Shadow

struct Kaito {
    runner: GameRunner,
    kaito: ObjectId,
    /// The first two attack P1, the last two attack P2.
    attackers: [ObjectId; 4],
    cloudshift: ObjectId,
}

/// The first `count` creatures connect; Kaito's trigger(s) are on the stack.
fn kaito_connects(count: usize) -> Kaito {
    let mut scenario = three_players();
    let kaito = scenario
        .add_planeswalker_from_oracle(P0, "Kaito, Dancing Shadow", "Kaito", 3, KAITO)
        .id();
    let attackers = ["A", "B", "C", "D"].map(|name| scenario.add_creature(P0, name, 1, 1).id());
    let cloudshift = instant(&mut scenario, P0, "Cloudshift", CLOUDSHIFT);
    let mut runner = scenario.build();
    let attacks: Vec<_> = attackers
        .into_iter()
        .zip([P1, P1, P2, P2])
        .take(count)
        .collect();
    attack(&mut runner, &attacks);
    pass_until(&mut runner, |r| {
        !r.state().stack.is_empty()
            || matches!(r.state().waiting_for, WaitingFor::OrderTriggers { .. })
    });
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
    }
    Kaito {
        runner,
        kaito,
        attackers,
        cloudshift,
    }
}

/// Decline whatever later offer Kaito's rider makes.
fn finish_kaito_rider(runner: &mut GameRunner) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("decline the rider");
    }
}

/// K1: the chosen creature goes to its owner's hand.
#[test]
fn kaito_returns_the_chosen_creature() {
    let mut board = kaito_connects(2);
    let runner = &mut board.runner;
    let [a, b, ..] = board.attackers;
    answer_may(runner, true);
    pick_one(runner, &[a, b], b);
    assert_eq!(zone(runner, b), Zone::Hand);
    assert_eq!(zone(runner, a), Zone::Battlefield);
    finish_kaito_rider(runner);
    assert_complete(runner.state());
}

/// K2: one trigger for each damaged player, each with that player's own sources.
#[test]
fn kaito_triggers_for_each_player_with_that_players_sources() {
    let mut board = kaito_connects(4);
    let runner = &mut board.runner;
    let [a, b, c, d] = board.attackers;
    let batches = bound_batches(runner, board.kaito);
    assert_eq!(batches.len(), 2, "one trigger for each damaged player");
    for batch in batches {
        let (pool, pick) = if batch.contains(&a) {
            ([a, b], b)
        } else {
            ([c, d], d)
        };
        answer_may(runner, true);
        pick_one(runner, &pool, pick);
        finish_kaito_rider(runner);
    }
    assert_complete(runner.state());
    for (id, expected) in [
        (a, Zone::Battlefield),
        (b, Zone::Hand),
        (c, Zone::Battlefield),
        (d, Zone::Hand),
    ] {
        assert_eq!(zone(runner, id), expected);
    }
}

/// K3: a creature blinked in response is a new object and is not offered.
#[test]
fn kaito_does_not_offer_a_blinked_creature() {
    let mut board = kaito_connects(2);
    let runner = &mut board.runner;
    let [a, b, ..] = board.attackers;
    runner.cast(board.cloudshift).target_objects(&[a]).commit();
    runner.resolve_top();
    assert_eq!(zone(runner, a), Zone::Battlefield, "blinked");
    answer_may(runner, true);
    finish_kaito_rider(runner);
    assert_complete(runner.state());
    assert_eq!(zone(runner, a), Zone::Battlefield);
    assert_eq!(zone(runner, b), Zone::Hand);
}

// ---------------------------------------------------------------- Conspiracy Theorist

struct Theorist {
    runner: GameRunner,
    shocks: [ObjectId; 2],
    land: ObjectId,
    purge: [ObjectId; 2],
}

/// P0 discards two Shocks and a land at once; the trigger is on the stack.
fn theorist_discards() -> Theorist {
    let mut scenario = three_players();
    scenario.add_creature_from_oracle(P0, "Conspiracy Theorist", 2, 2, CONSPIRACY_THEORIST);
    let shocks = [(); 2].map(|()| instant(&mut scenario, P0, "Shock", SHOCK));
    let land = scenario.add_land_to_hand(P0, "Land").id();
    let winds = instant(&mut scenario, P0, "Tolarian Winds", TOLARIAN_WINDS);
    let purge = [(); 2].map(|()| instant(&mut scenario, P1, "Coffin Purge", COFFIN_PURGE));
    let mut runner = scenario.build();
    runner.cast(winds).commit();
    resolve_one(&mut runner);
    for id in shocks.into_iter().chain([land]) {
        assert_eq!(zone(&runner, id), Zone::Graveyard, "reach: discarded");
    }
    assert_eq!(runner.state().stack.len(), 1, "exactly one trigger");
    Theorist {
        runner,
        shocks,
        land,
        purge,
    }
}

fn cast_shock_at_p1(runner: &mut GameRunner, shock: ObjectId) -> bool {
    let card_id = runner.state().objects[&shock].card_id;
    let cast = runner.act(GameAction::CastSpell {
        object_id: shock,
        card_id,
        targets: vec![],
        payment_mode: Default::default(),
    });
    if cast.is_err() {
        return false;
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("Shock P1");
    runner.advance_until_stack_empty();
    true
}

/// T1: the chosen card is exiled and may be cast; the other stays in the
/// graveyard and may not. The land was not one of the nonland cards.
#[test]
fn conspiracy_theorist_exiles_and_casts_only_the_chosen_card() {
    let mut board = theorist_discards();
    let runner = &mut board.runner;
    let [first, second] = board.shocks;
    answer_may(runner, true);
    pick_one(runner, &[first, second], second);
    assert_complete(runner.state());
    assert_eq!(zone(runner, second), Zone::Exile);
    assert_eq!(zone(runner, first), Zone::Graveyard);
    assert_eq!(zone(runner, board.land), Zone::Graveyard);
    let life = runner.life(P1);
    assert!(!cast_shock_at_p1(runner, first), "only the exiled card");
    assert!(cast_shock_at_p1(runner, second), "\"you may cast it\"");
    assert_eq!(runner.life(P1), life - 2);
}

/// T2 (control): declining exiles nothing and lets nothing be cast.
#[test]
fn conspiracy_theorist_can_be_declined() {
    let mut board = theorist_discards();
    let runner = &mut board.runner;
    answer_may(runner, false);
    assert_complete(runner.state());
    for shock in board.shocks {
        assert_eq!(zone(runner, shock), Zone::Graveyard);
        assert!(!cast_shock_at_p1(runner, shock));
    }
}

/// T3: one card left is exiled without a pick and may be cast; with none left,
/// nothing is offered.
#[test]
fn conspiracy_theorist_after_discards_left_the_graveyard() {
    for gone in [1, 2] {
        let mut board = theorist_discards();
        let runner = &mut board.runner;
        let [first, second] = board.shocks;
        for (spell, card) in board.purge.into_iter().zip([first, second]).take(gone) {
            runner.act(GameAction::PassPriority).expect("P0 passes");
            runner.cast(spell).target_objects(&[card]).commit();
            runner.resolve_top();
            assert_eq!(zone(runner, card), Zone::Exile);
        }
        assert_eq!(runner.state().stack.len(), 1, "reach: the trigger waits");
        if gone == 1 {
            answer_may(runner, true);
            assert_complete(runner.state());
            assert_eq!(zone(runner, second), Zone::Exile);
            assert!(!cast_shock_at_p1(runner, first), "not exiled by this");
            assert!(cast_shock_at_p1(runner, second));
        } else {
            pass_until_prompt(runner);
            assert_complete(runner.state());
            for shock in board.shocks {
                assert!(!cast_shock_at_p1(runner, shock));
            }
        }
    }
}

// ---------------------------------------------------------------- Controls

/// F1 (control): Descendants' Fury already chose from the damage sources.
#[test]
fn descendants_fury_still_picks_among_the_damage_sources() {
    let mut scenario = three_players();
    scenario.add_enchantment_from_oracle(P0, "Descendants' Fury", DESCENDANTS_FURY);
    let [a, b, elsewhere] =
        ["A", "B", "Elsewhere"].map(|name| scenario.add_creature(P0, name, 1, 1).id());
    let mut runner = scenario.build();
    attack(&mut runner, &[(a, P1), (b, P1)]);
    pass_until(&mut runner, |r| !r.state().stack.is_empty());
    answer_may(&mut runner, true);
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("a sacrifice pick, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    assert_eq!(sorted(cards.iter().copied()), sorted([a, b]));
    runner
        .act(GameAction::SelectCards { cards: vec![b] })
        .expect("sacrifice B");
    assert_eq!(zone(&runner, b), Zone::Graveyard);
    for id in [a, elsewhere] {
        assert_eq!(zone(&runner, id), Zone::Battlefield);
    }
}

/// C1 (control): Cannibalize's pool is its two real targets. A blinked target is
/// an illegal target (CR 608.2b): it is neither offered nor exiled.
#[test]
fn cannibalize_does_not_exile_a_blinked_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let spell = instant(&mut scenario, P0, "Cannibalize", CANNIBALIZE);
    let cloudshift = instant(&mut scenario, P0, "Cloudshift", CLOUDSHIFT);
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[a, b]).commit();
    runner.cast(cloudshift).target_objects(&[a]).commit();
    runner.resolve_top();
    assert_eq!(zone(&runner, a), Zone::Battlefield, "blinked");
    pass_until_prompt(&mut runner);
    if let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for {
        assert_eq!(cards, &[b], "only the legal target is offered");
        runner
            .act(GameAction::SelectCards { cards: vec![b] })
            .expect("exile the legal target");
    }
    assert_eq!(zone(&runner, b), Zone::Exile);
    assert_eq!(zone(&runner, a), Zone::Battlefield);
    assert_complete(runner.state());
}

/// CR 800.4a + CR 608.2d + CR 609.3: a player leaves while Cannibalize's pick is
/// open. With one target left, only it can be exiled, and there is no "other" to
/// get the counters; with none left, nothing happens.
#[test]
fn cannibalize_pick_drops_the_targets_that_left_with_their_owner() {
    for owners in [[P1, P2], [P2, P2]] {
        let mut scenario = three_players();
        let targets = owners.map(|owner| {
            scenario
                .add_creature(owner, "Bear", 2, 2)
                .controlled_by(P1)
                .id()
        });
        let bystander = scenario.add_creature(P0, "Bystander", 2, 2).id();
        let spell = instant(&mut scenario, P0, "Cannibalize", CANNIBALIZE);
        let mut runner = scenario.build();
        runner.cast(spell).target_objects(&targets).commit();
        pass_until_prompt(&mut runner);
        assert_eq!(open_pool(&runner), sorted(targets), "reach");
        concede(&mut runner, P2);
        if owners[0] == P1 {
            assert_eq!(open_pool(&runner), [targets[0]]);
            runner
                .act(GameAction::SelectCards {
                    cards: vec![targets[0]],
                })
                .expect("exile the one left");
            assert_eq!(zone(&runner, targets[0]), Zone::Exile);
        }
        assert_complete(runner.state());
        assert_eq!(zone(&runner, spell), Zone::Graveyard);
        assert_eq!(zone(&runner, bystander), Zone::Battlefield);
        for id in targets.into_iter().chain([bystander]) {
            let counters = runner.state().objects[&id]
                .counters(Reader::Outside)
                .values()
                .sum::<u32>();
            assert_eq!(counters, 0, "no other creature gets the counters");
        }
    }
}

/// CR 800.4a + CR 608.2d + CR 609.3 (V1-hostile): both of Cannibalize's targets
/// leave the game with their departed owner while the pick is open. The
/// complement is empty and binds to nothing — the spell is put into its owner's
/// graveyard and no counters are put anywhere. Standalone so the all-departed
/// base-RED is observable: in the test above, the same iteration is shadowed by
/// the first iteration's failure.
#[test]
fn cannibalize_pick_with_no_targets_left_settles_empty() {
    let mut scenario = three_players();
    let targets = [P2, P2].map(|owner| {
        scenario
            .add_creature(owner, "Bear", 2, 2)
            .controlled_by(P1)
            .id()
    });
    let bystander = scenario.add_creature(P0, "Bystander", 2, 2).id();
    let spell = instant(&mut scenario, P0, "Cannibalize", CANNIBALIZE);
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&targets).commit();
    pass_until_prompt(&mut runner);
    assert_eq!(open_pool(&runner), sorted(targets), "reach");
    concede(&mut runner, P2);
    assert_complete(runner.state());
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);
    for id in targets.into_iter().chain([bystander]) {
        let counters = runner.state().objects[&id]
            .counters(Reader::Outside)
            .values()
            .sum::<u32>();
        assert_eq!(counters, 0, "no other creature gets the counters");
    }
}

/// CR 800.4a + CR 608.2d + CR 609.3: the same for a card chosen from the zones of
/// a player who leaves. No card is left to exile, to put into a graveyard or on
/// top of a library, or to cast.
#[test]
fn a_pick_from_a_departed_players_cards_ends() {
    for (name, text) in [
        ("Psychic Intrusion", PSYCHIC_INTRUSION),
        ("Bamboozle", BAMBOOZLE),
    ] {
        let mut scenario = three_players();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, false, text)
            .with_mana_cost(ManaCost::zero())
            .id();
        for card in ["Hand A", "Hand B"] {
            instant(&mut scenario, P1, card, SHOCK);
        }
        let mut runner = scenario.build();
        runner.cast(spell).target_player(P1).commit();
        pass_until_prompt(&mut runner);
        assert!(!open_pool(&runner).is_empty(), "reach: {name}");
        concede(&mut runner, P1);
        assert_complete(runner.state());
        assert_eq!(zone(&runner, spell), Zone::Graveyard, "{name}");
        pass_until(&mut runner, |r| r.state().active_player == P2);
    }
}

/// Barrow-Blade names a single creature, so nothing is chosen.
#[test]
fn a_singular_block_trigger_asks_for_no_pick() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = three_players();
    let blade = scenario.add_real_card(P0, "Barrow-Blade", Zone::Battlefield, db);
    let bearer = scenario.add_creature(P0, "Bearer", 2, 2).id();
    let blockers = ["A", "B"].map(|name| scenario.add_creature(P1, name, 1, 1).id());
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), blade, bearer);
    attack(&mut runner, &[(bearer, P1)]);
    pass_until(&mut runner, |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        )
    });
    runner
        .declare_blockers(&[(blockers[0], bearer), (blockers[1], bearer)])
        .expect("blocks");
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
    }
    assert_eq!(
        runner.state().stack.len(),
        2,
        "one trigger for each blocker"
    );
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
}
