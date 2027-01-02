//! Issue #11931 — events a resolution-choice continuation emits after a pick
//! never reached trigger collection.
//!
//! Seed of Hope: "Mill two cards. You may put a permanent card from among the
//! milled cards into your hand. You gain 2 life." With Blech, Loafing Pest
//! ("Whenever you gain life, put a +1/+1 counter on each Pest, Bat, Insect,
//! Snake, and Spider you control.") on the battlefield, picking a milled card
//! at the `EffectZoneChoice` dropped the `LifeChanged` of "You gain 2 life":
//! the answer's collector kept only `PlayerPerformedAction` past the moved
//! cards and returned `WaitingForWithInlineTriggers`, so the post-action scan
//! skipped the rest.
//!
//! THE CLASS: a resolution-choice answer (pick / sacrifice / discard / bounce)
//! followed by a later instruction of the same resolution (CR 608.2c). Every
//! event that later instruction emits is a trigger event like any other
//! (CR 603.2), and each occurrence triggers an ability exactly once
//! (CR 603.2c). CR 119.9: any positive gain is a life-gain event.
//!
//! | # | test | pins | paired reach guard |
//! |---|------|------|--------------------|
//! | T1 | `seed_of_hope_pick_collects_blech_life_gain_trigger_once` | EZC `ChangeZone` pick: the continuation's life gain triggers Blech once (red at BASE) | the prompt is asked of P0 and offers the milled Bears; the Bears reach P0's hand; P0 is at 22 life |
//! | T2 | `seed_of_hope_no_pick_still_collects_blech_life_gain_trigger` | the decline leg (control row, green at BASE) | the same prompt guard; both milled cards stay in the graveyard |
//! | T3 | `tribute_to_hunger_sacrifice_answer_collects_blech_life_gain_trigger` | EZC `Sacrifice` answer (`finish_sacrifice_answer`): the life gain after an opponent's sacrifice triggers Blech once (red at BASE) | P1 is asked with both creatures; the chosen creature is in P1's graveyard |
//! | T4 | `innocent_blood_departure_settle_collects_loss_observer_once` | a departure that settles a sacrifice prompt: the departure's own `PlayerLost`, already collected, is not collected again by the answer (CR 800.4a + CR 603.2c) | the concede settles the batch in the same action (both collected picks sacrificed, the prompt is gone) |
//! | T5 | `victimize_devour_answer_collects_entry_counter_observer_once` | an as-enters (Devour) sacrifice answer that finishes a staged co-entry: both entrants' `CounterAdded` (CR 122.6) are collected once (red at BASE: growth 0) | the Devour answer's events show Spike Feeder entering, then its two +1/+1 counters |
//! | T6 | `abdel_adrian_soldier_from_the_pick_continuation_triggers_altar_once` | EZC `ChangeZone` pick: a token the continuation creates enters, and Altar of the Brood triggers once for it (CR 111.1 + CR 603.6a; red at BASE) | the prompt offers P0's Altar and Grizzly Bears; the Bears are in exile and one Soldier is on the battlefield |

use engine::game::object_reads::Reader;
use std::collections::HashSet;

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

// Verbatim Oracle text from data/mtgjson/AtomicCards.json.
const SEED_OF_HOPE: &str = "Mill two cards. You may put a permanent card from among the milled \
cards into your hand. You gain 2 life. (To mill two cards, put the top two cards of your library \
into your graveyard.)";
const BLECH: &str = "Whenever you gain life, put a +1/+1 counter on each Pest, Bat, Insect, \
Snake, and Spider you control.";
const AJANIS_PRIDEMATE: &str = "Whenever you gain life, put a +1/+1 counter on this creature.";
const GIANT_SPIDER: &str = "Reach (This creature can block creatures with flying.)";
const TRIBUTE_TO_HUNGER: &str = "Target opponent sacrifices a creature of their choice. You \
gain life equal to that creature's toughness.";
const VICTIMIZE: &str = "Choose two target creature cards in your graveyard. Sacrifice a \
creature. If you do, return the chosen cards to the battlefield tapped.";
const THUNDER_THRASH_ELDER: &str = "Devour 3 (As this creature enters, you may sacrifice any \
number of creatures. It enters with three times that many +1/+1 counters on it.)";
const SPIKE_FEEDER: &str = "This creature enters with two +1/+1 counters on it.\n{2}, Remove a \
+1/+1 counter from this creature: Put a +1/+1 counter on target creature.\nRemove a +1/+1 \
counter from this creature: You gain 2 life.";
const SIMIC_ASCENDANCY: &str = "{1}{G}{U}: Put a +1/+1 counter on target creature you \
control.\nWhenever one or more +1/+1 counters are put on a creature you control, put that many \
growth counters on this enchantment.\nAt the beginning of your upkeep, if this enchantment has \
twenty or more growth counters on it, you win the game.";

fn mana(color: ManaType, amount: usize) -> Vec<ManaUnit> {
    (0..amount)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn add_giant_spider(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Giant Spider", 2, 4)
        .from_oracle_text_with_keywords(&["Reach"], GIANT_SPIDER)
        .with_subtypes(vec!["Spider"])
        .id()
}

fn add_blech(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Blech, Loafing Pest", 3, 4, BLECH)
        .with_subtypes(vec!["Pest"])
        .id()
}

fn life(state: &GameState, player: PlayerId) -> i32 {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .life
}

fn counters(state: &GameState, id: ObjectId, counter_type: &CounterType) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(counter_type)
        .copied()
        .unwrap_or(0)
}

fn plus_one(state: &GameState, id: ObjectId) -> u32 {
    counters(state, id, &CounterType::Plus1Plus1)
}

/// Triggered abilities from `source` on the stack.
fn triggers_from(state: &GameState, source: ObjectId) -> usize {
    state
        .stack
        .iter()
        .filter(|entry| {
            matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                && entry.source_id == source
        })
        .count()
}

/// The open `EffectZoneChoice`'s chooser, offered cards and kind. Panics
/// unless the game is waiting on one.
fn zone_choice(state: &GameState) -> (PlayerId, Vec<ObjectId>, EffectKind) {
    match &state.waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            effect_kind,
            ..
        } => (*player, cards.clone(), *effect_kind),
        other => panic!("expected an EffectZoneChoice, got {other:?}"),
    }
}

fn set(ids: &[ObjectId]) -> HashSet<ObjectId> {
    ids.iter().copied().collect()
}

/// Pass priority until something other than a priority window is asked.
fn pass_until_a_prompt(runner: &mut GameRunner) {
    for _ in 0..12 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is accepted");
    }
    panic!(
        "no prompt was reached; waiting for {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority (ordering simultaneous triggers by identity) until a player
/// holds priority over an empty stack. Returns every event and the largest
/// number of `source`'s triggers seen on the stack at once.
fn settle(runner: &mut GameRunner, source: ObjectId) -> (Vec<GameEvent>, usize) {
    let mut events = Vec::new();
    let mut max_seen = triggers_from(runner.state(), source);
    for _ in 0..60 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return (events, max_seen);
            }
            WaitingFor::Priority { .. } => events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is accepted")
                    .events,
            ),
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
        max_seen = max_seen.max(triggers_from(runner.state(), source));
    }
    panic!(
        "the game did not settle; waiting for {:?}",
        runner.state().waiting_for
    );
}

/// Priority over an empty stack with no resolution frame left.
fn assert_settled(state: &GameState) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the game is back at a priority window, got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(
        state.resolution_stack.is_empty(),
        "no resolution frame is left behind"
    );
}

fn count_events(events: &[GameEvent], wanted: impl Fn(&GameEvent) -> bool) -> usize {
    events.iter().filter(|event| wanted(event)).count()
}

// ---------------------------------------------------------------------------
// T1 / T2: Seed of Hope + Blech (EZC ChangeZone pick)
// ---------------------------------------------------------------------------

/// CR 608.2c: Seed of Hope's three instructions run in order. CR 119.3 + CR
/// 119.9: "You gain 2 life" is a life-gain event whether or not a card was
/// picked. CR 603.2 + CR 603.2c: Blech ("Whenever you gain life") triggers on
/// it exactly once. CR 603.3: the trigger is put on the stack the next time a
/// player would receive priority, so it is there right after the answer.
fn seed_of_hope_board(pick: bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blech = add_blech(&mut scenario, P0);
    let spider = add_giant_spider(&mut scenario, P0);
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    // Multi-authority: P1's life-gain observer and P1's Spider must stay
    // silent on P0's gain ("you" / "you control").
    let pridemate = scenario
        .add_creature_from_oracle(P1, "Ajani's Pridemate", 2, 2, AJANIS_PRIDEMATE)
        .with_subtypes(vec!["Cat", "Soldier"])
        .id();
    let p1_spider = add_giant_spider(&mut scenario, P1);
    // Library top to bottom: Swamp, Grizzly Bears — the two milled cards.
    let milled_bears = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let milled_swamp = scenario.add_land_to_library_top(P0, "Swamp").id();
    let seed = scenario
        .add_spell_to_hand_from_oracle(P0, "Seed of Hope", true, SEED_OF_HOPE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Green, 1));
    let mut runner = scenario.build();
    let life_before = life(runner.state(), P0);

    runner.cast(seed).commit();
    pass_until_a_prompt(&mut runner);

    // Reach guard: the resolution is paused on P0's pick among the milled cards.
    assert_eq!(runner.waiting_for_kind(), "EffectZoneChoice");
    let (chooser, offered, _) = zone_choice(runner.state());
    assert_eq!(chooser, P0, "Seed of Hope's controller picks");
    assert!(
        offered.contains(&milled_bears),
        "the milled Grizzly Bears is offered, got {offered:?}"
    );

    let cards = if pick { vec![milled_bears] } else { vec![] };
    runner
        .act(GameAction::SelectCards { cards })
        .expect("the pick is accepted");

    let state = runner.state();
    if pick {
        assert_eq!(
            state.objects[&milled_bears].zone,
            Zone::Hand,
            "reach: the picked card is in P0's hand"
        );
    } else {
        assert_eq!(state.objects[&milled_bears].zone, Zone::Graveyard);
    }
    assert_eq!(state.objects[&milled_swamp].zone, Zone::Graveyard);
    assert_eq!(
        life(state, P0),
        life_before + 2,
        "reach: CR 119.3 — the continuation's \"You gain 2 life\" ran"
    );
    // The discriminating assertion: exactly one trigger, and it is Blech's.
    assert_eq!(
        state.stack.len(),
        1,
        "CR 603.2 + CR 603.2c: the life gain triggers Blech exactly once; stack = {:?}",
        state.stack
    );
    assert_eq!(
        triggers_from(state, blech),
        1,
        "the stack entry is Blech's trigger"
    );

    let (_, max_seen) = settle(&mut runner, blech);
    assert_eq!(max_seen, 1);
    let state = runner.state();
    assert_settled(state);
    assert_eq!(plus_one(state, blech), 1, "Blech is a Pest it controls");
    assert_eq!(plus_one(state, spider), 1, "P0's Giant Spider is a Spider");
    assert_eq!(plus_one(state, bears), 0, "a Bear is not a listed type");
    assert_eq!(
        plus_one(state, pridemate),
        0,
        "P1's Ajani's Pridemate: P1 gained no life"
    );
    assert_eq!(
        plus_one(state, p1_spider),
        0,
        "P1's Giant Spider: Blech counts only what its controller controls"
    );
    assert_eq!(life(state, P1), 20);
}

/// T1 (red at BASE): the pick leg.
#[test]
fn seed_of_hope_pick_collects_blech_life_gain_trigger_once() {
    seed_of_hope_board(true);
}

/// T2 (control, green at BASE): the decline leg.
#[test]
fn seed_of_hope_no_pick_still_collects_blech_life_gain_trigger() {
    seed_of_hope_board(false);
}

// ---------------------------------------------------------------------------
// T3: Tribute to Hunger + Blech (EZC Sacrifice answer)
// ---------------------------------------------------------------------------

/// CR 701.21a + CR 608.2c: P1 sacrifices a creature of their choice, then P0
/// gains life equal to that creature's toughness as it last existed on the
/// battlefield (Tribute to Hunger ruling): Giant Spider → 4. CR 603.2 +
/// CR 603.2c: P0's Blech triggers once on that gain, though P1 answered.
#[test]
fn tribute_to_hunger_sacrifice_answer_collects_blech_life_gain_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blech = add_blech(&mut scenario, P0);
    let tribute = scenario
        .add_spell_to_hand_from_oracle(P0, "Tribute to Hunger", true, TRIBUTE_TO_HUNGER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let spider = add_giant_spider(&mut scenario, P1);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let life_before = life(runner.state(), P0);

    runner.cast(tribute).target_player(P1).commit();
    pass_until_a_prompt(&mut runner);

    let (chooser, offered, kind) = zone_choice(runner.state());
    assert_eq!(chooser, P1, "reach: the targeted opponent chooses");
    assert_eq!(kind, EffectKind::Sacrifice);
    assert_eq!(set(&offered), set(&[spider, bears]));

    runner
        .act(GameAction::SelectCards {
            cards: vec![spider],
        })
        .expect("P1's sacrifice choice is accepted");

    let state = runner.state();
    assert_eq!(
        state.objects[&spider].zone,
        Zone::Graveyard,
        "reach: the chosen creature was sacrificed"
    );
    assert_eq!(state.objects[&bears].zone, Zone::Battlefield);
    assert_eq!(
        life(state, P0),
        life_before + 4,
        "Giant Spider's toughness 4 (not Grizzly Bears' 2)"
    );
    assert_eq!(
        state.stack.len(),
        1,
        "CR 603.2c: the life gain triggers Blech exactly once; stack = {:?}",
        state.stack
    );
    assert_eq!(triggers_from(state, blech), 1);

    let (_, max_seen) = settle(&mut runner, blech);
    assert_eq!(max_seen, 1);
    let state = runner.state();
    assert_settled(state);
    assert_eq!(plus_one(state, blech), 1);
}

// ---------------------------------------------------------------------------
// T4: Innocent Blood + Blood Tyrant (departure settles the sacrifice prompt)
// ---------------------------------------------------------------------------

/// Blood Tyrant: "Flying, trample / At the beginning of your upkeep, each
/// player loses 1 life. Put a +1/+1 counter on this creature for each 1 life
/// lost this way. / Whenever a player loses the game, put five +1/+1 counters
/// on this creature." Innocent Blood: "Each player sacrifices a creature of
/// their choice."
///
/// CR 104.3a: a concession is a loss (Blood Tyrant ruling: it triggers however
/// a player loses). CR 800.4a: the departed chooser sacrifices nothing, and
/// CR 101.4: the collected choices are sacrificed together. That settle runs
/// the answer inside the concede action, after the departure's own events.
/// CR 603.2c: the departure's `PlayerLost` was already collected, so the
/// answer's scan must not collect it again: one trigger, five counters.
#[test]
fn innocent_blood_departure_settle_collects_loss_observer_once() {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let blood = scenario.add_real_card(P0, "Innocent Blood", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Black, 1));
    let tyrant = scenario.add_real_card(P0, "Blood Tyrant", Zone::Battlefield, db);
    let c0 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let c1a = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let c1b = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let c2a = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let c2b = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    runner.cast(blood).commit();
    pass_until_a_prompt(&mut runner);
    let mut events = Vec::new();

    let (chooser, offered, kind) = zone_choice(runner.state());
    assert_eq!(kind, EffectKind::Sacrifice);
    assert_eq!((chooser, set(&offered)), (P0, set(&[tyrant, c0])));
    events.extend(
        runner
            .act(GameAction::SelectCards { cards: vec![c0] })
            .expect("P0 chooses")
            .events,
    );
    let (chooser, offered, _) = zone_choice(runner.state());
    assert_eq!((chooser, set(&offered)), (P1, set(&[c1a, c1b])));
    events.extend(
        runner
            .act(GameAction::SelectCards { cards: vec![c1a] })
            .expect("P1 chooses")
            .events,
    );
    let (chooser, offered, _) = zone_choice(runner.state());
    assert_eq!(
        (chooser, set(&offered)),
        (P2, set(&[c2a, c2b])),
        "reach: P2 is the current, last chooser"
    );

    let conceded = engine::game::engine::apply(
        runner.state_mut(),
        P2,
        GameAction::Concede { player_id: P2 },
    )
    .expect("a player may concede at any time")
    .events;

    // Reach guards: the departure settled the batch inside this action.
    assert_eq!(
        count_events(
            &conceded,
            |event| matches!(event, GameEvent::PlayerLost { player_id, .. } if *player_id == P2)
        ),
        1
    );
    for id in [c0, c1a] {
        assert_eq!(
            count_events(
                &conceded,
                |event| matches!(event, GameEvent::PermanentSacrificed { object_id, .. } if *object_id == id)
            ),
            1,
            "CR 101.4: the collected pick {id:?} is sacrificed by the settle"
        );
    }
    let state = runner.state();
    assert!(
        !matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }),
        "the batch is settled, got {:?}",
        state.waiting_for
    );
    // The discriminating assertion: one loss, one trigger.
    assert_eq!(
        triggers_from(state, tyrant),
        1,
        "CR 603.2c: P2's loss triggers Blood Tyrant exactly once; stack = {:?}",
        state.stack
    );
    events.extend(conceded);

    let (settled, max_seen) = settle(&mut runner, tyrant);
    events.extend(settled);
    assert_eq!(max_seen, 1);
    let state = runner.state();
    assert_settled(state);
    assert_eq!(plus_one(state, tyrant), 5, "one loss, five counters");
    assert_eq!(state.objects[&blood].zone, Zone::Graveyard);
    assert_eq!(
        count_events(
            &events,
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == blood)
        ),
        1
    );
    assert_eq!(state.objects[&c0].zone, Zone::Graveyard);
    assert_eq!(state.objects[&c1a].zone, Zone::Graveyard);
    assert_eq!(state.objects[&c1b].zone, Zone::Battlefield);
    for id in [c2a, c2b] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Exile,
            "CR 800.4a: P2's cards left the game with P2"
        );
    }
}

// ---------------------------------------------------------------------------
// T5: Victimize + Thunder-Thrash Elder + Spike Feeder + Simic Ascendancy
// ---------------------------------------------------------------------------

/// CR 701.21a + CR 608.2c: Victimize sacrifices Bears A, then returns Thunder-
/// Thrash Elder and Spike Feeder together. CR 702.82a: the Elder's Devour
/// pauses its entry for a sacrifice choice (Bears B); Spike Feeder enters with
/// two +1/+1 counters after that answer. CR 122.6 + Simic Ascendancy ruling: a
/// permanent entering with counters triggers "counters are put on" observers.
/// Both members enter in one staged batch after the Devour answer, so their
/// counter events are output of that answer's continuation (CR 608.2c).
/// CR 603.2c: Simic Ascendancy triggers once per counter event: 3 (Elder) +
/// 2 (Feeder) = 5 growth counters. Before #11931 the answer kept only
/// `PlayerPerformedAction` past its own sacrifice, so growth was 0.
#[test]
fn victimize_devour_answer_collects_entry_counter_observer_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ascendancy = scenario
        .add_enchantment_from_oracle(P0, "Simic Ascendancy", SIMIC_ASCENDANCY)
        .id();
    let bears_a = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bears_b = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let elder = scenario
        .add_creature_to_graveyard(P0, "Thunder-Thrash Elder", 1, 1)
        .from_oracle_text_with_keywords(&["Devour"], THUNDER_THRASH_ELDER)
        .with_subtypes(vec!["Lizard", "Warrior"])
        .id();
    let feeder = scenario
        .add_creature_to_graveyard(P0, "Spike Feeder", 0, 0)
        .from_oracle_text(SPIKE_FEEDER)
        .with_subtypes(vec!["Spike"])
        .id();
    let victimize = scenario
        .add_spell_to_hand_from_oracle(P0, "Victimize", false, VICTIMIZE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        })
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Black, 3));
    let mut runner = scenario.build();

    runner
        .cast(victimize)
        .target_objects(&[elder, feeder])
        .commit();
    pass_until_a_prompt(&mut runner);

    // Victimize's own sacrifice.
    let (chooser, offered, kind) = zone_choice(runner.state());
    assert_eq!(chooser, P0);
    assert_eq!(kind, EffectKind::Sacrifice);
    assert_eq!(set(&offered), set(&[bears_a, bears_b]));
    runner
        .act(GameAction::SelectCards {
            cards: vec![bears_a],
        })
        .expect("Victimize's sacrifice is accepted");

    // The Elder's Devour, paused inside the return.
    let (chooser, offered, kind) = zone_choice(runner.state());
    assert_eq!(chooser, P0);
    assert_eq!(kind, EffectKind::Sacrifice, "reach: the Devour prompt");
    assert_eq!(offered, vec![bears_b]);
    let devour_events = runner
        .act(GameAction::SelectCards {
            cards: vec![bears_b],
        })
        .expect("the Devour answer is accepted")
        .events;

    // Reach guard (a): Spike Feeder entered, then got its counters, inside the
    // staged batch this answer resumed.
    let feeder_entered = devour_events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == feeder
            )
        })
        .expect("reach: Spike Feeder enters during the Devour answer");
    let feeder_counters = devour_events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::CounterAdded {
                    object_id,
                    counter_type: CounterType::Plus1Plus1,
                    count: 2,
                    ..
                } if *object_id == feeder
            )
        })
        .expect("reach: Spike Feeder's two +1/+1 counters are put during the Devour answer");
    assert!(feeder_entered < feeder_counters);

    let (_, ascendancy_triggers) = settle(&mut runner, ascendancy);
    // CR 603.2c: two counter events (Elder's three, Feeder's two), so two
    // Simic Ascendancy triggers wait on the stack together, not one worth five.
    assert_eq!(
        ascendancy_triggers, 2,
        "one Simic Ascendancy trigger per counter event"
    );
    let state = runner.state();
    assert_settled(state);
    assert_eq!(state.objects[&bears_a].zone, Zone::Graveyard);
    assert_eq!(state.objects[&bears_b].zone, Zone::Graveyard);
    assert_eq!(state.objects[&elder].zone, Zone::Battlefield);
    assert_eq!(state.objects[&feeder].zone, Zone::Battlefield);
    assert_eq!(plus_one(state, elder), 3, "Devour 3 over one creature");
    // Reach guard (b).
    assert_eq!(plus_one(state, feeder), 2, "Spike Feeder enters with two");
    // The discriminating assertion.
    assert_eq!(
        counters(
            state,
            ascendancy,
            &CounterType::Generic("growth".to_string())
        ),
        5,
        "the two triggers add 3 + 2 growth counters"
    );
}

// ---------------------------------------------------------------------------
// T6: Abdel Adrian + Altar of the Brood (EZC ChangeZone pick, token entry)
// ---------------------------------------------------------------------------

/// Abdel Adrian, Gorion's Ward: "When Abdel Adrian enters, exile any number of
/// other nonland permanents you control until Abdel Adrian leaves the
/// battlefield. Create a 1/1 white Soldier creature token for each permanent
/// exiled this way." Altar of the Brood: "Whenever another permanent you
/// control enters, each opponent mills a card."
///
/// CR 608.2c: the Soldier is created by the instruction after the exile pick, so
/// its entry is output of the answer's continuation. CR 111.1 + CR 603.6a: a
/// token put onto the battlefield is a permanent entering, so Altar triggers for
/// it, once (CR 603.2c). P1's Altar of the Brood does not trigger: no
/// permanent P1 controls enters.
#[test]
fn abdel_adrian_soldier_from_the_pick_continuation_triggers_altar_once() {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let abdel = scenario.add_real_card(P0, "Abdel Adrian, Gorion's Ward", Zone::Hand, db);
    let p0_altar = scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let p1_altar = scenario.add_real_card(P1, "Altar of the Brood", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    scenario.with_mana_pool(P0, mana(ManaType::White, 5));
    let mut runner = scenario.build();

    runner.cast(abdel).commit();
    // Abdel resolves; order its enters trigger and Altar's by identity; resolve
    // until Abdel's trigger asks.
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::EffectZoneChoice { .. } => break,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is accepted");
            }
            other => panic!("unexpected prompt before Abdel's choice: {other:?}"),
        }
    }
    let (chooser, offered, kind) = zone_choice(runner.state());
    assert_eq!(chooser, P0, "Abdel's controller chooses");
    assert_eq!(kind, EffectKind::ChangeZone);
    assert_eq!(
        set(&offered),
        set(&[p0_altar, bears]),
        "the other nonland permanents P0 controls are offered"
    );
    let before = triggers_from(runner.state(), p0_altar);
    assert_eq!(triggers_from(runner.state(), p1_altar), 0);

    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("the pick is accepted");

    let state = runner.state();
    assert_eq!(
        state.objects[&bears].zone,
        Zone::Exile,
        "reach: the Bears were exiled"
    );
    let soldiers: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token && state.objects[id].name == "Soldier Token")
        .collect();
    assert_eq!(
        soldiers.len(),
        1,
        "reach: one Soldier for the one permanent exiled"
    );
    assert_eq!(state.objects[&soldiers[0]].controller, P0);
    // The discriminating assertion.
    assert_eq!(
        triggers_from(state, p0_altar),
        before + 1,
        "CR 603.6a + CR 603.2c: the Soldier's entry triggers P0's Altar exactly once; stack = {:?}",
        state.stack
    );
    assert_eq!(
        triggers_from(state, p1_altar),
        0,
        "P1's Altar: the Soldier is not a permanent P1 controls"
    );

    settle(&mut runner, p0_altar);
    let state = runner.state();
    assert_settled(state);
    let library = |player: PlayerId| {
        state
            .players
            .iter()
            .find(|p| p.id == player)
            .expect("player exists")
            .library
            .len()
    };
    assert_eq!(
        library(P1),
        1,
        "P1 milled for Abdel's entry and for the Soldier's"
    );
    assert_eq!(library(P0), 3, "P1's Altar never triggered");
}

// ---------------------------------------------------------------------------
// Siblings: the other answer handlers whose continuation runs before the
// shared collector (scoped bounce, and the two may-cost accept branches)
// ---------------------------------------------------------------------------

const DISPERSAL: &str = "Each opponent returns a nonland permanent they control with the \
greatest mana value among permanents they control to its owner's hand, then discards a card.";

fn library_size(state: &GameState, player: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .expect("player exists")
        .library
        .len()
}

/// Dispersal: "... returns a nonland permanent ... to its owner's hand, then
/// discards a card." Megrim: "Whenever an opponent discards a card, this
/// enchantment deals 2 damage to that player." CR 608.2c: the discard follows
/// P1's return answer, so it is output of that answer's continuation (P1's
/// only hand card is the returned one, so no second prompt opens). CR 603.2 +
/// CR 603.2c: Megrim triggers for it exactly once.
///
/// Guard, not a discriminator: the discard instruction collects its own
/// completed discard (`triggers::collect_completed_hand_discard`) inside the
/// continuation, so Megrim triggers with the old suffix filter too (measured).
/// The scoped-bounce collector's widened suffix finds that occurrence already
/// claimed and skips it; this row pins that it is not collected a second time.
#[test]
fn dispersal_return_answer_collects_the_following_discard_trigger_once() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let megrim = scenario.add_real_card(P0, "Megrim", Zone::Battlefield, db);
    let dispersal = scenario
        .add_spell_to_hand_from_oracle(P0, "Dispersal", true, DISPERSAL)
        .id();
    let p1_a = scenario.add_creature(P1, "P1 A", 1, 1).id();
    let p1_b = scenario.add_creature(P1, "P1 B", 1, 1).id();
    let mut runner = scenario.build();

    runner.cast(dispersal).resolve();
    let (chooser, offered, _) = zone_choice(runner.state());
    assert_eq!(chooser, P1, "the opponent chooses what returns");
    assert_eq!(set(&offered), set(&[p1_a, p1_b]));
    runner
        .act(GameAction::SelectCards { cards: vec![p1_a] })
        .expect("the return pick is accepted");

    let state = runner.state();
    assert_eq!(
        state.objects[&p1_a].zone,
        Zone::Graveyard,
        "reach: the returned card was P1's only hand card and was discarded"
    );
    assert_eq!(state.objects[&p1_b].zone, Zone::Battlefield);
    assert_eq!(
        triggers_from(state, megrim),
        1,
        "CR 603.2c: P1's discard triggers Megrim once; stack = {:?}",
        state.stack
    );

    settle(&mut runner, megrim);
    let state = runner.state();
    assert_settled(state);
    assert_eq!(life(state, P1), 18, "Megrim dealt 2 damage to P1");
}

/// Mox Diamond: "If this artifact would enter, you may discard a land card
/// instead. If you do, put this artifact onto the battlefield." Altar of the
/// Brood: "Whenever another permanent you control enters, each opponent mills a
/// card." The discard answer pays the cost; Mox Diamond then enters, after the
/// discard. CR 603.6a + CR 603.2c: Altar triggers for that entry exactly once.
#[test]
fn mox_diamond_discard_answer_collects_the_entry_trigger_once() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db);
    let mox = scenario.add_real_card(P0, "Mox Diamond", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let island = scenario.add_real_card(P0, "Island", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    let mut runner = scenario.build();

    runner.cast(mox).resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "Mox Diamond offers its discard, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accepting the discard is accepted");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DiscardChoice { .. }),
        "two lands: the discard asks, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("the discard pick is accepted");

    let state = runner.state();
    assert_eq!(state.objects[&forest].zone, Zone::Graveyard);
    assert_eq!(state.objects[&island].zone, Zone::Hand);
    assert_eq!(
        state.objects[&mox].zone,
        Zone::Battlefield,
        "reach: Mox Diamond entered"
    );
    // The discriminating assertion.
    assert_eq!(
        triggers_from(state, altar),
        1,
        "CR 603.6a + CR 603.2c: Mox Diamond's entry triggers Altar once; stack = {:?}",
        state.stack
    );

    let before = library_size(state, P1);
    settle(&mut runner, altar);
    let state = runner.state();
    assert_settled(state);
    assert_eq!(library_size(state, P1), before - 1, "P1 milled a card");
}

/// The Mimeoplasm: "As The Mimeoplasm enters, you may exile two creature cards
/// from graveyards. If you do, it enters as a copy of one of those cards ..."
/// (CR 614.1c: an "As [this permanent] enters" effect is a replacement effect.)
/// The exile answer pays for it; The Mimeoplasm then enters. CR 603.6a + CR
/// 603.2c: Altar of the Brood triggers for that entry exactly once; the two
/// cards moving from graveyard to exile are not entries.
#[test]
fn mimeoplasm_exile_answer_collects_the_entry_trigger_once() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db);
    let mimeoplasm = scenario.add_real_card(P0, "The Mimeoplasm", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let giant = scenario.add_real_card(P0, "Hill Giant", Zone::Graveyard, db);
    let angel = scenario.add_real_card(P0, "Serra Angel", Zone::Graveyard, db);
    for _ in 0..3 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    scenario.with_mana_pool(
        P0,
        [
            mana(ManaType::Black, 1),
            mana(ManaType::Green, 1),
            mana(ManaType::Blue, 3),
        ]
        .concat(),
    );
    let mut runner = scenario.build();

    runner.cast(mimeoplasm).resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "The Mimeoplasm offers its exile, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accepting the exile is accepted");
    let (chooser, offered, _) = zone_choice(runner.state());
    assert_eq!(chooser, P0);
    assert_eq!(set(&offered), set(&[bears, giant, angel]));
    runner
        .act(GameAction::SelectCards {
            cards: vec![bears, giant],
        })
        .expect("the exile pick is accepted");

    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Exile);
    assert_eq!(state.objects[&giant].zone, Zone::Exile);
    assert_eq!(
        state.objects[&mimeoplasm].zone,
        Zone::Battlefield,
        "reach: The Mimeoplasm entered"
    );
    // The discriminating assertion.
    assert_eq!(
        triggers_from(state, altar),
        1,
        "CR 603.6a + CR 603.2c: The Mimeoplasm's entry triggers Altar once; stack = {:?}",
        state.stack
    );

    let before = library_size(state, P1);
    settle(&mut runner, altar);
    let state = runner.state();
    assert_settled(state);
    assert_eq!(library_size(state, P1), before - 1, "P1 milled a card");
}
