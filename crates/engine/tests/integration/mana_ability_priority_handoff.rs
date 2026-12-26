//! CR 117.3c + CR 117.4 + CR 117.5 + CR 605.3a/b: when a priority holder's
//! mana ability, finished by any route, puts a triggered ability on the stack
//! (CR 603.3), is putting one there with the activator owed priority afterward
//! (a construction prompt, CR 603.3b / CR 603.3c / CR 603.3d, or a settlement pause with
//! the triggered ability waiting, CR 704.3 / CR 903.9a), or removes the
//! activator from the game, the pass sequence restarts: the activation was an
//! action taken after the recorded passes (CR 117.1b), so those passes were not
//! passes "in succession" with any later one (CR 117.4). The activator receives
//! priority after the triggered ability is put on the stack (CR 117.3c,
//! CR 117.5). When the activator left the game, CR 800.4a says where priority
//! goes (the next player in turn order); the restart itself is CR 117.4.
//!
//! When the activator stays in the game and no triggered ability is waiting,
//! being put on the stack or placed, the engine's existing behavior is
//! unchanged on every route: a single-step `ActivateAbility` restarts the pass
//! sequence, and a land tap, a mana-source activation or a mana ability
//! finished on its own prompt keeps the recorded passes. These rows pin that
//! existing behavior; no CR mandate is claimed for keeping the passes. A
//! restart made at a construction prompt stands even if the ability is then
//! removed, such as when no mode is chosen (CR 603.3c).
//!
//! Routes driven through `apply()` with printed cards: a single-step
//! activation, a land tap (`TapLandForMana`), a mana-source activation
//! (`ActivateManaSource`), the ability's own sacrifice answer (Ashnod's Altar),
//! colour answer and cost-replacement order answer, a paused triggered mana
//! ability's prompt (Kinnan's type choice, Snowfall's optional mana), and
//! confirming the ability's own manual payment window (Cabal Coffers).
//!
//! Verbatim Oracle text (MTGJSON AtomicCards 5.3.0+20261223):
//! - Phyrexian Altar: "Sacrifice a creature: Add one mana of any color."
//! - Ashnod's Altar: "Sacrifice a creature: Add {C}{C}."
//! - Nadier's Nightblade: "Whenever a token you control leaves the battlefield,
//!   each opponent loses 1 life and you gain 1 life."
//! - Raise the Alarm ({1}{W}): "Create two 1/1 white Soldier creature tokens."
//! - Voracious Hydra ({X}{G}{G}, 0/1): "Trample / This creature enters with X
//!   +1/+1 counters on it. / When this creature enters, choose one — /
//!   • Double the number of +1/+1 counters on this creature. / • This creature
//!   fights target creature you don't control." (not in the fixture; built from
//!   this text)
//! - City of Brass: "Whenever this land becomes tapped, it deals 1 damage to
//!   you. / {T}: Add one mana of any color."
//! - Basal Thrull: "{T}, Sacrifice this creature: Add {B}{B}."
//! - Zulaport Cutthroat: "Whenever this creature or another creature you
//!   control dies, each opponent loses 1 life and you gain 1 life."
//! - Sliver Queen ({W}{U}{B}{R}{G}, Legendary Creature — Sliver, 7/7): "{2}:
//!   Create a 1/1 colorless Sliver creature token."
//! - Basal Sliver: "All Slivers have "Sacrifice this permanent: Add {B}{B}.""
//! - Grizzly Bears ({1}{G}, 2/2) and Hill Giant ({3}{R}, 3/3): no rules text.
//! - Lotus Petal: "{T}, Sacrifice this artifact: Add one mana of any color."
//! - Mazirek, Kraul Death Priest: "Flying / Whenever a player sacrifices
//!   another permanent, put a +1/+1 counter on each creature you control."
//! - Rest in Peace: "When this enchantment enters, exile all graveyards. / If
//!   a card or token would be put into a graveyard from anywhere, exile it
//!   instead."
//! - Leyline of the Void: "If this card is in your opening hand, you may begin
//!   the game with it on the battlefield. / If a card would be put into an
//!   opponent's graveyard from anywhere, exile it instead."
//! - Kinnan, Bonder Prodigy: "Whenever you tap a nonland permanent for mana,
//!   add one mana of any type that permanent produced. / {5}{G}{U}: Look at the
//!   top five cards of your library. You may put a non-Human creature card from
//!   among them onto the battlefield. Put the rest on the bottom of your library
//!   in a random order."
//! - Faeburrow Elder: "Vigilance / This creature gets +1/+1 for each color
//!   among permanents you control. / {T}: For each color among permanents you
//!   control, add one mana of that color."
//! - Freyalise's Winds: "Whenever a permanent becomes tapped, put a wind
//!   counter on it. / If a permanent with a wind counter on it would untap
//!   during its controller's untap step, remove all wind counters from it
//!   instead."
//! - Snowfall: "Cumulative upkeep {U} (At the beginning of your upkeep, put an
//!   age counter on this permanent, then sacrifice it unless you pay its upkeep
//!   cost for each age counter on it.) / Whenever an Island is tapped for mana,
//!   its controller may add an additional {U}. If that Island is snow, its
//!   controller may add an additional {U}{U} instead. Spend this mana only to
//!   pay cumulative upkeep costs."
//! - Manabarbs: "Whenever a player taps a land for mana, this enchantment deals
//!   1 damage to that player."
//! - Blood Artist: "Whenever this creature or another creature dies, target
//!   player loses 1 life and you gain 1 life."
//! - Llanowar Elves: "{T}: Add {G}."
//! - Wild Growth: "Enchant land / Whenever enchanted land is tapped for mana,
//!   its controller adds an additional {G}."
//! - Cabal Coffers: "{2}, {T}: Add {B} for each Swamp you control."
//! - Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
//! - Elves of Deep Shadow ({G}, 1/1): "{T}: Add {B}. This creature deals 1
//!   damage to you." (not in the fixture; built from this text)
//! - Blood Celebrant: "{B}, Pay 1 life: Add one mana of any color."
//! - Adarkar Wastes: "{T}: Add {C}. / {T}: Add {W} or {U}. This land deals 1
//!   damage to you."
//! - Mana Confluence: "{T}, Pay 1 life: Add one mana of any color."
//! - Cryptolith Fragment (front face): "This artifact enters tapped. / {T}:
//!   Add one mana of any color. Each player loses 1 life. / At the beginning of
//!   your upkeep, if each player has 10 or less life, transform this artifact."
//! - Blood Tyrant: "Flying, trample / At the beginning of your upkeep, each
//!   player loses 1 life. Put a +1/+1 counter on this creature for each 1 life
//!   lost this way. / Whenever a player loses the game, put five +1/+1
//!   counters on this creature."
//!
//! Basic lands come from `add_basic_land` ("({T}: Add {G}.)" and kin).

use std::collections::BTreeSet;

use super::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::database::card_db::CardDatabase;
use engine::game::effects::attach::attach_to;
use engine::game::layers::flush_layers;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::pending_decision_bindings;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, ManaChoice, ManaChoiceContext, ManaChoicePrompt, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const ELVES_OF_DEEP_SHADOW: &str = "{T}: Add {B}. This creature deals 1 damage to you.";

const VORACIOUS_HYDRA: &str = "Trample\nThis creature enters with X +1/+1 counters on it.\nWhen this creature enters, choose one —\n• Double the number of +1/+1 counters on this creature.\n• This creature fights target creature you don't control.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the checked-in integration fixture holds every card")
}

fn priority_holder(runner: &GameRunner) -> Option<PlayerId> {
    let WaitingFor::Priority { player } = runner.state().waiting_for else {
        return None;
    };
    Some(player)
}

fn passes(runner: &GameRunner) -> BTreeSet<PlayerId> {
    runner.state().priority_passes.clone()
}

fn seats(players: &[PlayerId]) -> BTreeSet<PlayerId> {
    players.iter().copied().collect()
}

fn bound_seats(runner: &GameRunner) -> Vec<PlayerId> {
    pending_decision_bindings(runner.state())
        .iter()
        .map(|binding| binding.semantic_owner)
        .collect()
}

fn pass(runner: &mut GameRunner, seat: PlayerId) {
    assert_eq!(
        priority_holder(runner),
        Some(seat),
        "reach guard: {seat:?} holds priority before passing, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::PassPriority)
        .unwrap_or_else(|err| panic!("{seat:?} passes: {err:?}"));
}

fn top_source(runner: &GameRunner) -> Option<ObjectId> {
    runner.state().stack.last().map(|entry| entry.source_id)
}

fn pool(runner: &GameRunner, seat: PlayerId) -> usize {
    runner.state().players[seat.0 as usize].mana_pool.total()
}

fn pool_color(runner: &GameRunner, seat: PlayerId, color: ManaType) -> usize {
    runner.state().players[seat.0 as usize]
        .mana_pool
        .count_color(color)
}

fn zone(runner: &GameRunner, object: ObjectId) -> Option<Zone> {
    runner.state().objects.get(&object).map(|obj| obj.zone)
}

/// Fixture setup with precedent (`goaded_creature_under_pacifism_visible.rs`):
/// `seat` becomes the active player holding priority.
fn make_active(runner: &mut GameRunner, seat: PlayerId) {
    let state = runner.state_mut();
    state.active_player = seat;
    state.priority_player = seat;
    state.waiting_for = WaitingFor::Priority { player: seat };
}

/// A window of `players` seats in `format`, P1 active in its precombat main
/// phase. P1 casts Lightning Bolt targeting itself (paid from a floating {R},
/// so no land of P1's is tapped) and every other seat but P0 passes after P1.
/// P0 then holds priority over the Bolt with every other seat's pass recorded.
/// `extra` adds the board under test.
fn window(
    players: u8,
    format: FormatConfig,
    extra: impl FnOnce(&mut GameScenario, &CardDatabase),
) -> GameRunner {
    let db = db();
    let mut scenario = GameScenario::new_with_format(format, players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    extra(&mut scenario, db);
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());
    make_active(&mut runner, P1);
    runner.state_mut().players[P1.0 as usize]
        .mana_pool
        .add(ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    drop(runner.cast(bolt).target_player(P1).commit());
    assert_eq!(runner.state().stack.len(), 1, "reach guard: Bolt is cast");
    let others: Vec<PlayerId> = (1..players).map(PlayerId).collect();
    for &seat in &others {
        pass(&mut runner, seat);
    }
    assert_eq!(
        priority_holder(&runner),
        Some(P0),
        "reach guard: P0 holds priority over the Bolt"
    );
    assert_eq!(
        passes(&runner),
        seats(&others),
        "reach guard: every other seat has passed"
    );
    runner
}

/// Common window: three players (P1 and P2 pass over P1's Bolt).
fn bolt_window(extra: impl FnOnce(&mut GameScenario, &CardDatabase)) -> GameRunner {
    let runner = window(3, FormatConfig::standard(), extra);
    assert_eq!(passes(&runner), seats(&[P1, P2]), "reach guard");
    runner
}

/// Commander window: four players (P1, P2 and P3 pass over P1's Bolt). P0's
/// commander is Sliver Queen, a legendary creature card (CR 903.3); fixture
/// setup designates it, as `aether_gale_multi_target_commander_return.rs`
/// does. Every other P0 card the rows add lies inside its WUBRG colour
/// identity (CR 903.5c) and has a distinct name (CR 903.5b).
fn commander_window(
    extra: impl FnOnce(&mut GameScenario, &CardDatabase),
) -> (GameRunner, ObjectId) {
    let mut queen = None;
    let mut runner = window(4, FormatConfig::commander(), |scenario, db| {
        extra(scenario, db);
        queen = Some(scenario.add_real_card(P0, "Sliver Queen", Zone::Battlefield, db));
    });
    let queen = queen.unwrap();
    runner
        .state_mut()
        .objects
        .get_mut(&queen)
        .expect("Sliver Queen is on the battlefield")
        .is_commander = true;
    assert_eq!(passes(&runner), seats(&[P1, P2, P3]), "reach guard");
    (runner, queen)
}

/// The engine-offered `TapLandForMana` / `ActivateManaSource` row for `source`.
fn offered_mana_action(
    runner: &GameRunner,
    source: ObjectId,
    pick: impl Fn(&GameAction) -> bool,
) -> GameAction {
    let (flat, _, grouped) = legal_actions_full(runner.state());
    grouped
        .get(&source)
        .into_iter()
        .flatten()
        .chain(flat.iter())
        .find(|action| {
            let names_source = matches!(
                action,
                GameAction::TapLandForMana { selection, .. }
                    | GameAction::ActivateManaSource { selection }
                    if selection.source.object_id == source
            );
            names_source && pick(action)
        })
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "the engine must offer a mana action for {source:?} at {:?}",
                runner.state().waiting_for
            )
        })
}

fn is_land_tap(action: &GameAction) -> bool {
    matches!(action, GameAction::TapLandForMana { .. })
}

/// The engine-authored `ActivateManaSource` for `source`, built from the public
/// `activatable_mana_source_selections` (no priority legal-action surface
/// offers this action; a protocol client submits the authored selection, which
/// the reducer revalidates exactly).
fn authored_source_activation(runner: &GameRunner, source: ObjectId) -> GameAction {
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == source)
        .expect("the engine authors a mana-source selection for the source");
    GameAction::ActivateManaSource { selection }
}

fn activate(runner: &mut GameRunner, source: ObjectId, ability_index: usize) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap_or_else(|err| panic!("activating {source:?}: {err:?}"));
}

/// The aura enchants `land`: the only land on the battlefield, which its entry
/// already attached it to.
fn attach_aura(runner: &mut GameRunner, aura: ObjectId, land: ObjectId) {
    if runner.state().objects[&aura].attached_to.is_none() {
        attach_to(runner.state_mut(), aura, land);
    }
    flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&land].attachments.contains(&aura),
        "reach guard: the aura enchants the land"
    );
}

/// The index of `source`'s mana ability, printed or granted (read after
/// `flush_layers`, so a granted ability such as Basal Sliver's is present).
fn mana_ability_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|def| matches!(*def.effect, Effect::Mana { .. }))
        .expect("the source has a mana ability")
}

/// Answer an open single-colour prompt with `color` (or the first option).
fn choose_color(runner: &mut GameRunner, color: ManaType) {
    let chosen = match &runner.state().waiting_for {
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } => {
            if options.contains(&color) {
                color
            } else {
                options[0]
            }
        }
        other => panic!("expected a single-colour mana prompt, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(chosen),
            count: 1,
        })
        .expect("the colour answer applies");
}

fn assert_waiting(runner: &GameRunner, expected: &str, what: &str) {
    assert_eq!(
        runner.state().waiting_for.variant_name(),
        expected,
        "reach guard: {what}, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 117.3c + CR 117.4: the activator holds priority and the pass sequence has
/// started over.
fn assert_restarted_with(runner: &GameRunner, activator: PlayerId) {
    assert_eq!(
        priority_holder(runner),
        Some(activator),
        "CR 117.3c: the activator receives priority after its mana ability, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().priority_passes.is_empty(),
        "CR 117.4 + CR 117.5: a triggered ability joined the stack, so the earlier passes \
         were not passes on it; got {:?}",
        runner.state().priority_passes
    );
}

/// Unchanged existing behavior for a mana ability that places nothing on a
/// land-tap / mana-source / own-prompt route: the activator keeps priority and
/// the recorded passes stand.
fn assert_kept_passes(runner: &GameRunner, recorded: &[PlayerId]) {
    assert_eq!(
        priority_holder(runner),
        Some(P0),
        "CR 117.3c: the activator keeps priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        passes(runner),
        seats(recorded),
        "unchanged existing behavior: the recorded passes stand when nothing is placed"
    );
}

/// V1, the reported game. CR 117.3c + CR 117.4 + CR 117.5 + CR 603.3: P0
/// (not the active player) sacrifices a Soldier token (created by casting
/// Raise the Alarm) to Phyrexian Altar over P1's Voracious Hydra trigger after
/// P1, P2 and P3 passed. Nadier's Nightblade triggers; it goes on the stack and
/// P0 receives priority with the pass sequence restarted, so P0 is bound to
/// decide.
#[test]
fn altar_token_sacrifice_hands_priority_back_to_its_activator() {
    let db = db();
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let hydra = scenario
        .add_creature_to_hand_from_oracle(P1, "Voracious Hydra", 0, 1, VORACIOUS_HYDRA)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Green, ManaCostShard::Green],
            generic: 0,
        })
        .id();
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let nightblade = scenario.add_real_card(P0, "Nadier's Nightblade", Zone::Battlefield, db);
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db);
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());

    // P0 creates its Soldier tokens through the rules: Raise the Alarm, paid
    // from two floating {W} on P0's own turn.
    make_active(&mut runner, P0);
    for _ in 0..2 {
        runner.state_mut().players[P0.0 as usize]
            .mana_pool
            .add(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    }
    drop(runner.cast(alarm).commit());
    assert_eq!(
        top_source(&runner),
        Some(alarm),
        "reach guard: Raise the Alarm is on the stack"
    );
    for seat in [P0, P1, P2, P3] {
        pass(&mut runner, seat);
    }
    let tokens: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield && obj.controller == P0)
        .map(|obj| obj.id)
        .collect();
    assert_eq!(
        tokens.len(),
        2,
        "reach guard: Raise the Alarm created two Soldier tokens"
    );
    let token = tokens[0];

    make_active(&mut runner, P1);
    drop(runner.cast(hydra).x(1).commit());
    for seat in [P1, P2, P3, P0] {
        pass(&mut runner, seat);
    }
    // Hydra resolved; P1 builds its enters trigger: the fight mode, targeting
    // Nadier's Nightblade.
    for _ in 0..6 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => break,
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![1] })
                    .expect("P1 chooses the fight mode");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(nightblade)),
                    })
                    .expect("P1 targets Nadier's Nightblade");
            }
            other => panic!("unexpected prompt while building Hydra's trigger: {other:?}"),
        }
    }
    assert_eq!(
        zone(&runner, hydra),
        Some(Zone::Battlefield),
        "reach guard: Hydra resolved"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: Hydra's trigger is on the stack"
    );
    assert_eq!(top_source(&runner), Some(hydra));
    for seat in [P1, P2, P3] {
        pass(&mut runner, seat);
    }
    assert_eq!(priority_holder(&runner), Some(P0), "reach guard");
    assert_eq!(passes(&runner), seats(&[P1, P2, P3]), "reach guard");

    activate(&mut runner, altar, 0);
    runner
        .act(GameAction::SelectCards { cards: vec![token] })
        .expect("P0 sacrifices the token");
    assert_waiting(&runner, "ChooseManaColor", "the Altar asks for a colour");
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Black),
            count: 1,
        })
        .expect("P0 takes black");

    assert_eq!(pool_color(&runner, P0, ManaType::Black), 1, "reach guard");
    assert_ne!(
        zone(&runner, token),
        Some(Zone::Battlefield),
        "reach guard: the token left the battlefield"
    );
    assert_eq!(runner.state().stack.len(), 2, "reach guard");
    assert_eq!(
        top_source(&runner),
        Some(nightblade),
        "reach guard: Nadier's Nightblade's trigger is on top"
    );
    assert_restarted_with(&runner, P0);
    assert!(
        bound_seats(&runner).contains(&P0),
        "the priority holder is bound to decide"
    );

    pass(&mut runner, P0);
    assert_eq!(
        priority_holder(&runner),
        Some(P1),
        "CR 117.4: P0's pass does not complete a succession over the new trigger"
    );
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the Nightblade trigger is still on the stack"
    );
    for seat in [P1, P2, P3] {
        pass(&mut runner, seat);
    }
    assert_eq!(runner.life(P0), 21, "the Nightblade trigger resolved");
    for seat in [P1, P2, P3] {
        assert_eq!(runner.life(seat), 19);
    }
    assert_eq!(
        priority_holder(&runner),
        Some(P1),
        "CR 117.3b: the active player"
    );
    assert_eq!(top_source(&runner), Some(hydra));
}

/// V2. CR 117.3c + CR 117.4 + CR 117.5 (ruling: "you can tap City of Brass, put
/// its triggered ability on the stack, and then respond to that ability"):
/// P0's `TapLandForMana` on City of Brass.
#[test]
fn city_of_brass_land_tap_hands_priority_back_and_restarts_passes() {
    let mut city = None;
    let mut runner = bolt_window(|scenario, db| {
        city = Some(scenario.add_real_card(P0, "City of Brass", Zone::Battlefield, db));
    });
    let city = city.unwrap();
    let tap = offered_mana_action(&runner, city, is_land_tap);
    runner.act(tap).expect("P0 taps City of Brass");

    assert_eq!(pool(&runner, P0), 1, "reach guard: the land produced mana");
    assert_eq!(runner.state().stack.len(), 2, "reach guard");
    assert_eq!(top_source(&runner), Some(city), "reach guard");
    assert_restarted_with(&runner, P0);
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
    assert_eq!(runner.state().stack.len(), 2);
}

fn thrull_board(observers: &[(PlayerId, &'static str)]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut ids = None;
    let runner = bolt_window(|scenario, db| {
        let thrull = scenario.add_real_card(P0, "Basal Thrull", Zone::Battlefield, db);
        let observers: Vec<ObjectId> = observers
            .iter()
            .map(|&(seat, name)| scenario.add_real_card(seat, name, Zone::Battlefield, db))
            .collect();
        ids = Some((thrull, observers));
    });
    let (thrull, observers) = ids.unwrap();
    (runner, thrull, observers)
}

/// V3. CR 117.3c + CR 605.3b: Basal Thrull through `ActivateManaSource`;
/// Zulaport Cutthroat's dies trigger goes on the stack. No priority
/// legal-action surface offers this action (`mana_actions_for_player` emits
/// `ActivateAbility` for a nonland mana ability). Production reaches the
/// reducer arm when a protocol client submits the engine-authored selection
/// from `activatable_mana_source_selections`, which this row builds.
#[test]
fn basal_thrull_mana_source_activation_hands_priority_back() {
    let (mut runner, thrull, observers) = thrull_board(&[(P0, "Zulaport Cutthroat")]);
    let action = authored_source_activation(&runner, thrull);
    runner.act(action).expect("P0 activates Basal Thrull");

    assert_eq!(pool_color(&runner, P0, ManaType::Black), 2, "reach guard");
    assert_eq!(zone(&runner, thrull), Some(Zone::Graveyard));
    assert_eq!(top_source(&runner), Some(observers[0]), "reach guard");
    assert_restarted_with(&runner, P0);
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
}

/// V4 (guard; unchanged existing behavior). The same board through a
/// single-step `ActivateAbility`.
#[test]
fn basal_thrull_single_step_activation_hands_priority_back() {
    let (mut runner, thrull, observers) = thrull_board(&[(P0, "Zulaport Cutthroat")]);
    activate(&mut runner, thrull, 0);

    assert_eq!(pool_color(&runner, P0, ManaType::Black), 2, "reach guard");
    assert_eq!(zone(&runner, thrull), Some(Zone::Graveyard));
    assert_eq!(top_source(&runner), Some(observers[0]), "reach guard");
    assert_restarted_with(&runner, P0);
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
}

/// V5. CR 117.3c + CR 117.4: Lotus Petal's own colour prompt finishes the
/// activation; Mazirek, controlled by P2, triggers on the sacrifice. P0 — not
/// the trigger's controller and not the active player — receives priority.
#[test]
fn lotus_petal_colour_answer_hands_priority_to_the_activator_not_the_trigger_controller() {
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let petal = scenario.add_real_card(P0, "Lotus Petal", Zone::Battlefield, db);
        let mazirek =
            scenario.add_real_card(P2, "Mazirek, Kraul Death Priest", Zone::Battlefield, db);
        ids = Some((petal, mazirek));
    });
    let (petal, mazirek) = ids.unwrap();
    activate(&mut runner, petal, 0);
    assert_waiting(&runner, "ChooseManaColor", "Lotus Petal asks for a colour");
    choose_color(&mut runner, ManaType::Green);

    assert_eq!(pool(&runner, P0), 1, "reach guard");
    assert_eq!(zone(&runner, petal), Some(Zone::Graveyard));
    let top = runner.state().stack.last().expect("a trigger was placed");
    assert_eq!(top.source_id, mazirek, "reach guard: Mazirek's trigger");
    assert_eq!(top.controller, P2, "reach guard: P2 controls the trigger");
    assert_restarted_with(&runner, P0);
}

/// V6. CR 616.1 + CR 701.21a + CR 614.6: Basal Thrull sacrificed under Rest in
/// Peace and Leyline of the Void pauses on the replacement order; answering it
/// finishes the mana ability. The sacrifice is still a sacrifice, so Mazirek
/// (P0) triggers.
#[test]
fn replacement_order_answer_inside_a_mana_cost_hands_priority_back() {
    use engine::types::game_state::PendingCostMoveResume;
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let thrull = scenario.add_real_card(P0, "Basal Thrull", Zone::Battlefield, db);
        let mazirek =
            scenario.add_real_card(P0, "Mazirek, Kraul Death Priest", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
        ids = Some((thrull, mazirek));
    });
    let (thrull, mazirek) = ids.unwrap();
    activate(&mut runner, thrull, 0);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) && matches!(
            runner.state().pending_cost_move_resume,
            Some(PendingCostMoveResume::ManaAbilityPayment { .. })
        ),
        "reach guard: the sacrifice is paused for a replacement order, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 orders the replacements");

    assert!(
        pool_color(&runner, P0, ManaType::Black) >= 2,
        "reach guard: the mana ability completed"
    );
    assert_eq!(zone(&runner, thrull), Some(Zone::Exile));
    assert_eq!(
        top_source(&runner),
        Some(mazirek),
        "reach guard: Mazirek's trigger"
    );
    assert_restarted_with(&runner, P0);
}

/// The engine-offered `ActivateAbility` for `source`'s mana ability.
fn offered_activation(runner: &GameRunner, source: ObjectId) -> GameAction {
    let (flat, _, grouped) = legal_actions_full(runner.state());
    grouped
        .get(&source)
        .into_iter()
        .flatten()
        .chain(flat.iter())
        .find(|action| {
            matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == source)
        })
        .cloned()
        .expect("the engine offers the source's mana ability")
}

/// Faeburrow Elder tapped with Kinnan, Bonder Prodigy out, up to Kinnan's
/// open type choice (a triggered mana ability, CR 605.4a; its choice is made
/// while applying the effect, CR 608.2d).
fn kinnan_board(with_winds: bool) -> (GameRunner, Option<ObjectId>) {
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let elder = scenario.add_real_card(P0, "Faeburrow Elder", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Kinnan, Bonder Prodigy", Zone::Battlefield, db);
        let winds = with_winds
            .then(|| scenario.add_real_card(P2, "Freyalise's Winds", Zone::Battlefield, db));
        ids = Some((elder, winds));
    });
    let (elder, winds) = ids.unwrap();
    let activation = offered_activation(&runner, elder);
    runner.act(activation).expect("P0 taps Faeburrow Elder");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseManaColor {
                player,
                context: ManaChoiceContext::ResolvingEffect(_),
                ..
            } if *player == P0
        ),
        "reach guard: Kinnan's type choice is open for P0, got {:?}",
        runner.state().waiting_for
    );
    choose_color(&mut runner, ManaType::Blue);
    assert_eq!(
        pool(&runner, P0),
        4,
        "reach guard: the Elder's {{G}}{{W}}{{U}} plus Kinnan's {{U}}"
    );
    (runner, winds)
}

/// V7. CR 605.4a + CR 608.2d + CR 117.4: P0 taps Faeburrow Elder (offered
/// `ActivateAbility`) with Kinnan, Bonder Prodigy out. Kinnan's type choice is
/// the finishing answer. P2's Freyalise's Winds triggered on the Elder becoming
/// tapped; that trigger is on the stack, P0 holds priority and the pass
/// sequence restarts.
#[test]
fn triggered_mana_colour_answer_restarts_the_pass_sequence() {
    let (mut runner, winds) = kinnan_board(true);
    let winds = winds.unwrap();
    assert_eq!(
        top_source(&runner),
        Some(winds),
        "reach guard: Freyalise's Winds' trigger"
    );
    assert_eq!(runner.state().stack.len(), 2, "reach guard");
    assert_restarted_with(&runner, P0);
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
    assert_eq!(top_source(&runner), Some(winds));
}

/// An Island under Snowfall tapped by P0 (offered `TapLandForMana`), up to and
/// through Snowfall's optional additional {U} (CR 605.4a).
fn snowfall_board(with_manabarbs: bool, accept: bool) -> (GameRunner, Option<ObjectId>) {
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let island = scenario.add_basic_land(P0, ManaColor::Blue);
        scenario.add_real_card(P0, "Snowfall", Zone::Battlefield, db);
        let barbs =
            with_manabarbs.then(|| scenario.add_real_card(P2, "Manabarbs", Zone::Battlefield, db));
        ids = Some((island, barbs));
    });
    let (island, barbs) = ids.unwrap();
    let tap = offered_mana_action(&runner, island, is_land_tap);
    runner.act(tap).expect("P0 taps the Island");
    assert_waiting(
        &runner,
        "OptionalEffectChoice",
        "Snowfall asks whether to add {U}",
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("P0 answers Snowfall");
    assert_eq!(
        pool_color(&runner, P0, ManaType::Blue),
        if accept { 2 } else { 1 },
        "reach guard (accept = {accept})"
    );
    (runner, barbs)
}

/// V8. CR 605.4a + CR 117.4: an Island under Snowfall, with P2's Manabarbs.
/// Snowfall's optional additional {U} is accepted, then (fresh board) declined;
/// either way Manabarbs' trigger is on the stack and P0 holds priority with the
/// passes restarted.
#[test]
fn optional_triggered_mana_answer_restarts_the_pass_sequence() {
    for accept in [true, false] {
        let (runner, barbs) = snowfall_board(true, accept);
        assert_eq!(
            top_source(&runner),
            barbs,
            "reach guard: Manabarbs' trigger (accept = {accept})"
        );
        assert_restarted_with(&runner, P0);
    }
}

/// V9. CR 603.3d + CR 117.4: Basal Thrull through the engine-authored
/// `ActivateManaSource` (as V3) with Blood Artist: its targeted trigger pauses
/// while it is put on the stack. The pass sequence has already restarted at
/// that prompt (the discriminating assertion), and after the target answer P0
/// holds priority (completion check).
#[test]
fn trigger_construction_prompt_after_a_mana_ability_restarts_and_returns_to_the_activator() {
    let (mut runner, thrull, observers) = thrull_board(&[(P0, "Blood Artist")]);
    let action = authored_source_activation(&runner, thrull);
    runner.act(action).expect("P0 activates Basal Thrull");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P0
        ),
        "reach guard: Blood Artist's target is being chosen, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().priority_passes.is_empty(),
        "CR 117.4: a triggered ability is being put on the stack, got {:?}",
        runner.state().priority_passes
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 targets P1");

    assert_eq!(top_source(&runner), Some(observers[0]), "reach guard");
    assert_restarted_with(&runner, P0);
}

/// V9b. CR 117.3c + CR 117.5 + CR 603.3d: the same with Blood Artist controlled
/// by P2. P2 chooses the trigger's target; afterward the activator P0 — not P2
/// (the chooser) and not the active player P1 — receives priority with the pass
/// sequence restarted.
#[test]
fn opponents_trigger_construction_prompt_returns_priority_to_the_activator() {
    let (mut runner, thrull, observers) = thrull_board(&[(P2, "Blood Artist")]);
    let action = authored_source_activation(&runner, thrull);
    runner.act(action).expect("P0 activates Basal Thrull");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P2
        ),
        "reach guard: P2 chooses Blood Artist's target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("P2 targets P0");

    let top = runner.state().stack.last().expect("a trigger was placed");
    assert_eq!(
        top.source_id, observers[0],
        "reach guard: Blood Artist's trigger"
    );
    assert_eq!(top.controller, P2, "reach guard: P2 controls the trigger");
    assert_restarted_with(&runner, P0);
}

/// The stack sources above the Bolt, by name.
fn sources_above_bolt(runner: &GameRunner) -> BTreeSet<String> {
    let state = runner.state();
    state
        .stack
        .iter()
        .skip(1)
        .map(|entry| state.objects[&entry.source_id].name.clone())
        .collect()
}

fn thrull_zulaport_mazirek() -> (GameRunner, ObjectId) {
    let (runner, thrull, _) = thrull_board(&[
        (P0, "Zulaport Cutthroat"),
        (P0, "Mazirek, Kraul Death Priest"),
    ]);
    (runner, thrull)
}

fn assert_two_trigger_order_prompt(runner: &GameRunner) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::OrderTriggers { player, triggers } if *player == P0 && triggers.len() == 2
        ),
        "reach guard: P0 orders Zulaport Cutthroat's and Mazirek's triggers, got {:?}",
        runner.state().waiting_for
    );
}

fn order_both(runner: &mut GameRunner) {
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P0 orders the triggers");
    assert_eq!(
        sources_above_bolt(runner),
        ["Mazirek, Kraul Death Priest", "Zulaport Cutthroat"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>(),
        "reach guard: both triggers are on the stack above the Bolt"
    );
}

/// V18. CR 603.3b + CR 117.4 + CR 117.5 + CR 117.3c: P0 activates Basal Thrull
/// through the engine-authored `ActivateManaSource` with Zulaport Cutthroat
/// and Mazirek, Kraul Death Priest out. Both trigger; P0 orders them as part of
/// putting them on the stack, so the ordering prompt opens before either is on
/// the stack. The pass sequence has restarted at that prompt, and after the
/// order P0 holds priority.
#[test]
fn trigger_ordering_prompt_after_a_mana_source_activation_restarts_and_returns_to_the_activator() {
    let (mut runner, thrull) = thrull_zulaport_mazirek();
    let stack_before: Vec<_> = runner.state().stack.iter().map(|e| e.id).collect();
    let action = authored_source_activation(&runner, thrull);
    runner.act(action).expect("P0 activates Basal Thrull");

    assert_two_trigger_order_prompt(&runner);
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        stack_before,
        "reach guard: nothing new is on the stack at the ordering prompt"
    );
    assert_eq!(zone(&runner, thrull), Some(Zone::Graveyard), "reach guard");
    assert_eq!(pool_color(&runner, P0, ManaType::Black), 2, "reach guard");
    assert!(
        runner.state().priority_passes.is_empty(),
        "CR 117.4 + CR 603.3b: triggered abilities are being put on the stack, got {:?}",
        runner.state().priority_passes
    );

    order_both(&mut runner);
    assert_restarted_with(&runner, P0);
    assert_eq!(
        bound_seats(&runner),
        vec![P0],
        "the activator is bound to decide"
    );
}

/// V18s (guard; unchanged existing behavior). The same board through a
/// single-step `ActivateAbility`.
#[test]
fn trigger_ordering_prompt_after_a_single_step_activation_keeps_restarting() {
    let (mut runner, thrull) = thrull_zulaport_mazirek();
    activate(&mut runner, thrull, 0);
    assert_two_trigger_order_prompt(&runner);
    assert!(runner.state().priority_passes.is_empty());

    order_both(&mut runner);
    assert_restarted_with(&runner, P0);
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
}

/// A four-seat window (P1, P2 and P3 pass over P1's Bolt) where P0 starts
/// Cabal Coffers with manual payment, its {2} floating in P0's pool, beside a
/// Swamp. `observers` are added under P2. Returns the runner at the open
/// payment window with Coffers' id.
fn coffers_manual_payment_board(observers: &[&'static str]) -> (GameRunner, ObjectId) {
    let mut coffers = None;
    let mut runner = window(4, FormatConfig::free_for_all(), |scenario, db| {
        coffers = Some(scenario.add_real_card(P0, "Cabal Coffers", Zone::Battlefield, db));
        scenario.add_basic_land(P0, ManaColor::Black);
        for &name in observers {
            scenario.add_real_card(P2, name, Zone::Battlefield, db);
        }
    });
    let coffers = coffers.unwrap();
    assert_eq!(passes(&runner), seats(&[P1, P2, P3]), "reach guard");
    for _ in 0..2 {
        runner.state_mut().players[P0.0 as usize]
            .mana_pool
            .add(ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    }
    runner
        .act(GameAction::ActivateAbility {
            source_id: coffers,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("P0 starts Cabal Coffers with manual payment");
    assert_waiting(
        &runner,
        "ManaAbilityManaPayment",
        "Cabal Coffers' payment window is open",
    );
    (runner, coffers)
}

/// P0 confirms Cabal Coffers' manual payment by passing in its payment window
/// (CR 601.2h via CR 602.2b): the {2} is paid from the pool, Coffers taps and
/// adds {B} for its controller's one Swamp (CR 605.3a).
fn confirm_coffers_payment(runner: &mut GameRunner, coffers: ObjectId) {
    runner
        .act(GameAction::PassPriority)
        .expect("P0 confirms Cabal Coffers' payment");
    assert!(runner.state().objects[&coffers].tapped, "reach guard");
    assert_eq!(pool_color(runner, P0, ManaType::Black), 1, "reach guard");
    assert_eq!(pool_color(runner, P0, ManaType::Red), 0, "reach guard");
}

/// V19. CR 117.3c + CR 117.4 + CR 117.5 + CR 603.3: P0 finishes Cabal Coffers
/// by confirming its manual payment window. P2's Manabarbs triggers on Coffers
/// being tapped for mana; it goes on the stack and P0 — not its controller P2
/// and not the active player P1 — receives priority with P1's, P2's and P3's
/// passes cleared.
#[test]
fn manual_payment_confirmation_with_a_waiting_trigger_hands_priority_back() {
    let (mut runner, coffers) = coffers_manual_payment_board(&["Manabarbs"]);
    confirm_coffers_payment(&mut runner, coffers);

    assert_eq!(
        sources_above_bolt(&runner),
        BTreeSet::from(["Manabarbs".to_string()]),
        "reach guard: Manabarbs' trigger is on the stack above the Bolt"
    );
    let top = runner.state().stack.last().expect("a trigger was placed");
    assert_eq!(top.controller, P2, "reach guard: P2 controls the trigger");
    assert_restarted_with(&runner, P0);
    assert_eq!(
        bound_seats(&runner),
        vec![P0],
        "the activator is bound to decide"
    );
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
}

/// V19o. CR 603.3b + CR 117.4 + CR 117.5 + CR 117.3c: the same confirmation
/// with P2's Manabarbs and Freyalise's Winds. Both trigger on Coffers becoming
/// tapped for mana, so P2 orders its two triggers as part of putting them on
/// the stack and the ordering prompt opens before either is on the stack. The
/// pass sequence has restarted at that prompt; after P2's order the activator
/// P0 — not P2 (the orderer) and not the active player P1 — holds priority.
#[test]
fn manual_payment_confirmation_with_an_opponents_ordering_prompt_returns_priority_to_the_activator()
{
    let (mut runner, coffers) = coffers_manual_payment_board(&["Manabarbs", "Freyalise's Winds"]);
    let stack_before: Vec<_> = runner.state().stack.iter().map(|e| e.id).collect();
    confirm_coffers_payment(&mut runner, coffers);

    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::OrderTriggers { player, triggers } if *player == P2 && triggers.len() == 2
        ),
        "reach guard: P2 orders Manabarbs' and Freyalise's Winds' triggers, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        stack_before,
        "reach guard: nothing new is on the stack at the ordering prompt"
    );
    assert!(
        runner.state().priority_passes.is_empty(),
        "CR 117.4 + CR 603.3b: triggered abilities are being put on the stack, got {:?}",
        runner.state().priority_passes
    );

    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P2 orders the triggers");
    assert_eq!(
        sources_above_bolt(&runner),
        ["Freyalise's Winds", "Manabarbs"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>(),
        "reach guard: both triggers are on the stack above the Bolt"
    );
    assert_restarted_with(&runner, P0);
    assert_eq!(
        bound_seats(&runner),
        vec![P0],
        "the activator is bound to decide"
    );
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
}

/// N12 (guard; unchanged existing behavior). The same confirmation with nothing
/// watching: nothing is placed, P0 keeps priority and the passes stand.
#[test]
fn manual_payment_confirmation_without_a_trigger_keeps_the_recorded_passes() {
    let (mut runner, coffers) = coffers_manual_payment_board(&[]);
    confirm_coffers_payment(&mut runner, coffers);
    assert_eq!(runner.state().stack.len(), 1, "reach guard: nothing placed");
    assert_kept_passes(&runner, &[P1, P2, P3]);
}

/// CR 704.5a + CR 800.4a + CR 117.4: P0, the activator, has left the game; P1
/// holds priority with the pass sequence restarted, bound to decide.
fn assert_departed_activator_restarted(runner: &GameRunner) {
    let p0 = &runner.state().players[P0.0 as usize];
    assert!(
        p0.is_eliminated && p0.life <= 0,
        "reach guard: CR 704.5a removed P0 (life {}, eliminated {})",
        p0.life,
        p0.is_eliminated
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: only the Bolt is on the stack"
    );
    assert_eq!(
        priority_holder(runner),
        Some(P1),
        "CR 800.4a: priority passes to the next player in turn order, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().priority_passes.is_empty(),
        "CR 117.4: the activator's action came after the recorded passes, so none \
         stands; got {:?}",
        runner.state().priority_passes
    );
    assert!(bound_seats(runner).contains(&P1), "P1 is bound to decide");
}

/// After the activator left: P1's pass hands priority to P2 with the Bolt still
/// on the stack (the sequence restarted; it was not completed by the old
/// passes).
fn assert_p1_pass_reaches_p2(runner: &mut GameRunner) {
    pass(runner, P1);
    assert_eq!(priority_holder(runner), Some(P2), "CR 117.3d");
    assert_eq!(runner.state().stack.len(), 1, "the Bolt has not resolved");
}

/// V10 (guard; unchanged existing behavior). CR 120.3a + CR 117.5 + CR 704.5a:
/// Elves of Deep Shadow activated single-step by P0 at 1 life. Its damage
/// takes P0 to 0, P0 loses before receiving priority, and P1 receives priority
/// (CR 800.4a) with the sequence restarted (CR 117.4).
#[test]
fn elves_of_deep_shadow_killing_its_activator_restarts_for_the_next_player() {
    let mut elves = None;
    let mut runner = bolt_window(|scenario, _db| {
        elves = Some(
            scenario
                .add_creature_from_oracle(P0, "Elves of Deep Shadow", 1, 1, ELVES_OF_DEEP_SHADOW)
                .id(),
        );
        scenario.with_life(P0, 1);
    });
    let elves = elves.unwrap();
    let index = mana_ability_index(&runner, elves);
    activate(&mut runner, elves, index);

    assert_eq!(runner.life(P0), 0, "reach guard: CR 120.3a");
    assert_departed_activator_restarted(&runner);
    assert_p1_pass_reaches_p2(&mut runner);
    pass(&mut runner, P2);
    assert!(runner.state().stack.is_empty(), "CR 117.4");
    assert_eq!(runner.life(P1), 17, "the Bolt resolved");
}

/// V11. CR 119.4 + CR 704.5a: Blood Celebrant activated by P0 at 1 life
/// (paying its last life). The colour answer finishes the ability, P0 leaves,
/// and P1 receives priority (CR 800.4a) with the sequence restarted (CR 117.4).
#[test]
fn blood_celebrant_paying_the_last_life_restarts_for_the_next_player() {
    let mut celebrant = None;
    let mut runner = bolt_window(|scenario, db| {
        celebrant = Some(scenario.add_real_card(P0, "Blood Celebrant", Zone::Battlefield, db));
        scenario.with_life(P0, 1);
    });
    let celebrant = celebrant.unwrap();
    // Fixture setup: the {B} for Blood Celebrant's cost floats in P0's pool.
    runner.state_mut().players[P0.0 as usize]
        .mana_pool
        .add(ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]));
    let index = mana_ability_index(&runner, celebrant);
    activate(&mut runner, celebrant, index);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseManaColor {
                player,
                context: ManaChoiceContext::ManaAbility(_),
                ..
            } if *player == P0
        ),
        "reach guard: Blood Celebrant asks P0 for a colour, got {:?}",
        runner.state().waiting_for
    );
    choose_color(&mut runner, ManaType::Green);

    assert_departed_activator_restarted(&runner);
    assert_p1_pass_reaches_p2(&mut runner);
}

/// The engine-offered `TapLandForMana` row for `land` producing `mana_type`.
fn offered_land_tap_for(runner: &GameRunner, land: ObjectId, mana_type: ManaType) -> GameAction {
    offered_mana_action(runner, land, |action| {
        matches!(
            action,
            GameAction::TapLandForMana { selection, .. } if selection.mana_type == mana_type
        )
    })
}

/// V12. CR 120.3a + CR 704.5a: Adarkar Wastes tapped for {W} by P0 at 1 life.
/// The land's damage takes P0 to 0, P0 leaves, and P1 receives priority
/// (CR 800.4a) with the sequence restarted (CR 117.4).
#[test]
fn adarkar_wastes_killing_its_activator_restarts_for_the_next_player() {
    let mut wastes = None;
    let mut runner = bolt_window(|scenario, db| {
        wastes = Some(scenario.add_real_card(P0, "Adarkar Wastes", Zone::Battlefield, db));
        scenario.with_life(P0, 1);
    });
    let tap = offered_land_tap_for(&runner, wastes.unwrap(), ManaType::White);
    runner.act(tap).expect("P0 taps Adarkar Wastes for {W}");

    assert_departed_activator_restarted(&runner);
    assert_p1_pass_reaches_p2(&mut runner);
    pass(&mut runner, P2);
    assert!(runner.state().stack.is_empty(), "CR 117.4");
    assert_eq!(runner.life(P1), 17, "the Bolt resolved");
}

/// V13. CR 119.4 + CR 704.5a: Mana Confluence tapped for {G} by P0 at 1 life:
/// the life payment removes P0, and P1 receives priority (CR 800.4a) with the
/// sequence restarted (CR 117.4).
#[test]
fn mana_confluence_paying_the_last_life_restarts_for_the_next_player() {
    let mut confluence = None;
    let mut runner = bolt_window(|scenario, db| {
        confluence = Some(scenario.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db));
        scenario.with_life(P0, 1);
    });
    let tap = offered_land_tap_for(&runner, confluence.unwrap(), ManaType::Green);
    runner.act(tap).expect("P0 taps Mana Confluence for {G}");

    assert_departed_activator_restarted(&runner);
    assert_p1_pass_reaches_p2(&mut runner);
}

/// Ashnod's Altar with Grizzly Bears and `other` on P0's battlefield; P0
/// activates the Altar and answers its sacrifice prompt with the Bears, which
/// finishes the ability (no colour prompt: it adds {C}{C}).
fn ashnod_sacrifices_bears(other: &'static str) -> (GameRunner, ObjectId, ObjectId) {
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let other = scenario.add_real_card(P0, other, Zone::Battlefield, db);
        ids = Some((altar, bears, other));
    });
    let (altar, bears, other) = ids.unwrap();
    activate(&mut runner, altar, 0);
    assert_waiting(&runner, "PayCost", "Ashnod's Altar asks for a sacrifice");
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("P0 sacrifices Grizzly Bears");
    assert_eq!(
        pool_color(&runner, P0, ManaType::Colorless),
        2,
        "reach guard: the sacrifice answer finished the ability"
    );
    assert_eq!(zone(&runner, bears), Some(Zone::Graveyard), "reach guard");
    (runner, bears, other)
}

/// V14. CR 117.3c + CR 117.4 + CR 117.5: Ashnod's Altar's own sacrifice answer
/// finishes the mana ability; Zulaport Cutthroat triggers on Grizzly Bears
/// dying. P0 holds priority with the pass sequence restarted.
#[test]
fn ashnod_altar_sacrifice_answer_hands_priority_back() {
    let (runner, _, zulaport) = ashnod_sacrifices_bears("Zulaport Cutthroat");
    assert_eq!(
        top_source(&runner),
        Some(zulaport),
        "reach guard: Zulaport Cutthroat's trigger"
    );
    assert_restarted_with(&runner, P0);
}

/// N8 (unchanged existing behavior). The same route with Hill Giant in place of
/// Zulaport Cutthroat: nothing is placed and the passes stand.
#[test]
fn ashnod_altar_sacrifice_answer_without_a_trigger_keeps_the_recorded_passes() {
    let (runner, _, _) = ashnod_sacrifices_bears("Hill Giant");
    assert_eq!(runner.state().stack.len(), 1, "reach guard: nothing placed");
    assert_kept_passes(&runner, &[P1, P2]);
}

/// How P0's commander Sliver Queen leaves the battlefield as a mana ability's
/// cost in the commander window.
#[derive(Clone, Copy, Debug)]
enum CommanderSacrificeRoute {
    /// Phyrexian Altar: sacrifice answer, then the colour answer finishes.
    AltarColour,
    /// Basal Sliver's granted "Sacrifice this permanent: Add {B}{B}." through
    /// the engine-authored `ActivateManaSource`.
    BasalSliverSource,
    /// Ashnod's Altar: the sacrifice answer finishes.
    AshnodSacrifice,
    /// Basal Sliver's granted ability through a single-step `ActivateAbility`.
    BasalSliverSingleStep,
}

/// The commander window with Sliver Queen sacrificed by `route`, with Zulaport
/// Cutthroat (`observer`) or Grizzly Bears beside it, run to the CR 903.9a
/// commander-zone choice.
fn commander_sacrificed(route: CommanderSacrificeRoute, observer: bool) -> (GameRunner, ObjectId) {
    use CommanderSacrificeRoute::*;
    let mut altar = None;
    let (mut runner, queen) = commander_window(|scenario, db| {
        altar = match route {
            AltarColour => {
                Some(scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db))
            }
            AshnodSacrifice => {
                Some(scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db))
            }
            BasalSliverSource | BasalSliverSingleStep => {
                scenario.add_real_card(P0, "Basal Sliver", Zone::Battlefield, db);
                None
            }
        };
        let body = if observer {
            "Zulaport Cutthroat"
        } else {
            "Grizzly Bears"
        };
        scenario.add_real_card(P0, body, Zone::Battlefield, db);
    });
    match route {
        AltarColour | AshnodSacrifice => {
            activate(&mut runner, altar.unwrap(), 0);
            assert_waiting(&runner, "PayCost", "the Altar asks for a sacrifice");
            runner
                .act(GameAction::SelectCards { cards: vec![queen] })
                .expect("P0 sacrifices Sliver Queen");
            if matches!(route, AltarColour) {
                assert_waiting(
                    &runner,
                    "ChooseManaColor",
                    "Phyrexian Altar asks for a colour",
                );
                choose_color(&mut runner, ManaType::Black);
            }
        }
        BasalSliverSource => {
            let action = authored_source_activation(&runner, queen);
            runner
                .act(action)
                .expect("P0 activates Sliver Queen's granted ability");
        }
        BasalSliverSingleStep => {
            let index = mana_ability_index(&runner, queen);
            activate(&mut runner, queen, index);
        }
    }
    assert_waiting(
        &runner,
        "CommanderZoneChoice",
        &format!("{route:?}: CR 903.9a pauses for the commander's zone"),
    );
    assert_eq!(
        zone(&runner, queen),
        Some(Zone::Graveyard),
        "reach guard ({route:?}): the commander is in the graveyard at the pause"
    );
    let expected_pool = match route {
        AltarColour => 1,
        BasalSliverSource | BasalSliverSingleStep | AshnodSacrifice => 2,
    };
    assert_eq!(
        pool(&runner, P0),
        expected_pool,
        "reach guard ({route:?}): the mana ability produced its mana"
    );
    (runner, queen)
}

/// After P0 accepts the commander-zone choice: Sliver Queen is in the command
/// zone, Zulaport Cutthroat's trigger is on the stack and P0 holds priority
/// with the pass sequence restarted.
fn accept_and_assert_restarted(
    mut runner: GameRunner,
    queen: ObjectId,
    route: CommanderSacrificeRoute,
) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 moves Sliver Queen to the command zone");
    assert_eq!(
        zone(&runner, queen),
        Some(Zone::Command),
        "reach guard ({route:?}): the commander is in the command zone"
    );
    assert_eq!(
        sources_above_bolt(&runner),
        BTreeSet::from(["Zulaport Cutthroat".to_string()]),
        "reach guard ({route:?}): Zulaport Cutthroat's trigger is on the stack"
    );
    assert_restarted_with(&runner, P0);
    assert!(
        bound_seats(&runner).contains(&P0),
        "{route:?}: the activator is bound to decide"
    );
}

/// V15. CR 704.3 + CR 903.9a + CR 117.5 + CR 117.4 + CR 117.3c: P0's commander
/// Sliver Queen goes to the graveyard as the sacrifice cost of a mana ability P0
/// activates (Phyrexian Altar's colour answer, Basal Sliver's granted ability
/// through `ActivateManaSource`, Ashnod's Altar's sacrifice answer), with
/// Zulaport Cutthroat out. State-based actions pause on the commander-zone
/// choice with Zulaport's trigger waiting to be put on the stack: the pass
/// sequence restarts at that pause, and after P0 answers, the trigger is on the
/// stack and P0 holds priority.
#[test]
fn commander_zone_pause_with_a_waiting_trigger_restarts_and_returns_to_the_activator() {
    use CommanderSacrificeRoute::*;
    for route in [AltarColour, BasalSliverSource, AshnodSacrifice] {
        let (runner, queen) = commander_sacrificed(route, true);
        assert!(
            !runner.state().deferred_triggers.is_empty(),
            "reach guard ({route:?}): Zulaport Cutthroat's trigger waits behind the pause"
        );
        assert!(
            runner.state().priority_passes.is_empty(),
            "{route:?}: CR 117.4 + CR 117.5: a triggered ability waits to be put on the stack, \
             got {:?}",
            runner.state().priority_passes
        );
        accept_and_assert_restarted(runner, queen, route);
    }
}

/// V16 (guard; unchanged existing behavior). The same pause reached through a
/// single-step `ActivateAbility` of Basal Sliver's granted ability.
#[test]
fn commander_zone_pause_after_a_single_step_activation_keeps_restarting() {
    let route = CommanderSacrificeRoute::BasalSliverSingleStep;
    let (runner, queen) = commander_sacrificed(route, true);
    assert_eq!(
        runner.state().deferred_triggers.len(),
        1,
        "reach guard: Zulaport Cutthroat's trigger waits behind the pause"
    );
    assert!(runner.state().priority_passes.is_empty());
    accept_and_assert_restarted(runner, queen, route);
}

/// N9 (unchanged existing behavior, pause only). Phyrexian Altar sacrifices
/// Sliver Queen with Grizzly Bears beside it and no observer: the pause holds no
/// triggered ability, so nothing restarts there. The state after the answer is
/// deliberately not asserted (a pre-existing defect reported separately).
#[test]
fn commander_zone_pause_without_a_waiting_trigger_keeps_the_recorded_passes() {
    let (runner, _) = commander_sacrificed(CommanderSacrificeRoute::AltarColour, false);
    assert!(
        runner.state().deferred_triggers.is_empty(),
        "reach guard: no triggered ability waits behind the pause"
    );
    assert_eq!(
        passes(&runner),
        seats(&[P1, P2, P3]),
        "unchanged existing behavior: the recorded passes stand at the pause"
    );
}

/// N1 (unchanged existing behavior; the upstream Spirit Guide test pins the
/// same). Llanowar Elves activated single-step places nothing on the stack;
/// the single-step activation restarts the pass sequence, so P0's pass hands
/// priority to P1 with the Bolt still on the stack.
#[test]
fn bare_single_step_mana_activation_keeps_restarting_the_pass_sequence() {
    let mut elves = None;
    let mut runner = bolt_window(|scenario, db| {
        elves = Some(scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db));
    });
    activate(&mut runner, elves.unwrap(), 0);
    assert_eq!(pool_color(&runner, P0, ManaType::Green), 1, "reach guard");
    assert_eq!(priority_holder(&runner), Some(P0), "CR 117.3c");
    assert!(
        runner.state().priority_passes.is_empty(),
        "unchanged existing behavior: a single-step mana activation restarts the sequence"
    );
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1));
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the Bolt is still on the stack"
    );
}

/// N2 (unchanged existing behavior). CR 605.4a: Wild Growth's triggered mana
/// ability does not use the stack, so tapping its Forest places nothing and the
/// passes stand.
#[test]
fn triggered_mana_ability_land_tap_keeps_the_recorded_passes() {
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let growth = scenario.add_real_card(P0, "Wild Growth", Zone::Battlefield, db);
        ids = Some((forest, growth));
    });
    let (forest, growth) = ids.unwrap();
    attach_aura(&mut runner, growth, forest);
    let tap = offered_mana_action(&runner, forest, is_land_tap);
    runner.act(tap).expect("P0 taps the Forest");
    assert_eq!(pool_color(&runner, P0, ManaType::Green), 2, "reach guard");
    assert_kept_passes(&runner, &[P1, P2]);
    pass(&mut runner, P0);
    assert!(
        runner.state().stack.is_empty(),
        "unchanged existing behavior: the earlier passes still count"
    );
    assert_eq!(runner.life(P1), 17);
}

/// N3a (unchanged existing behavior). The active player taps a Forest and
/// passes; the opponent passes; the phase ends and the unspent mana empties
/// (CR 500.5).
#[test]
fn tap_then_pass_still_ends_the_phase() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let tap = offered_mana_action(&runner, forest, is_land_tap);
    runner.act(tap).expect("P0 taps the Forest");
    assert_eq!(pool(&runner, P0), 1, "reach guard");
    pass(&mut runner, P0);
    pass(&mut runner, P1);
    assert_ne!(runner.state().phase, Phase::PreCombatMain, "CR 117.4");
    assert_eq!(pool(&runner, P0), 0, "CR 500.5");
}

/// N3b (unchanged existing behavior). The non-active player taps for mana after
/// the active player passed, then passes: the phase still ends.
#[test]
fn non_active_tap_after_the_others_passed_then_pass_still_ends_the_phase() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    pass(&mut runner, P0);
    assert_eq!(priority_holder(&runner), Some(P1), "reach guard");
    let tap = offered_mana_action(&runner, forest, is_land_tap);
    runner.act(tap).expect("P1 taps the Forest");
    assert_eq!(pool(&runner, P1), 1, "reach guard");
    pass(&mut runner, P1);
    assert_ne!(
        runner.state().phase,
        Phase::PreCombatMain,
        "unchanged existing behavior: the earlier pass still counts"
    );
}

/// N4 (unchanged existing behavior). CR 117.1d + CR 601.2g: City of Brass
/// tapped while P0 pays for its own Lightning Bolt belongs to the cast; its
/// trigger goes above the Bolt and P0, the caster, receives priority.
#[test]
fn mana_ability_inside_a_cast_stays_owned_by_the_cast() {
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let city = scenario.add_real_card(P0, "City of Brass", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        ids = Some((city, bolt));
    });
    let (city, bolt) = ids.unwrap();
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("P0 casts Lightning Bolt");
    for _ in 0..6 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("P0 targets P1");
            }
            WaitingFor::ManaPayment { .. } => {
                if pool(&runner, P0) == 0 && !runner.state().objects[&city].tapped {
                    let tap = offered_mana_action(&runner, city, |action| {
                        matches!(
                            action,
                            GameAction::TapLandForMana { selection, .. }
                                if selection.mana_type == ManaType::Red
                        )
                    });
                    runner.act(tap).expect("P0 taps City of Brass while paying");
                } else {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("P0 finishes the payment");
                }
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt while casting: {other:?}"),
        }
    }
    let stack: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(stack.len(), 3, "both Bolts and City's trigger: {stack:?}");
    assert_eq!(stack[1], bolt, "P0's Bolt above P1's");
    assert_eq!(stack[2], city, "City's trigger above the Bolt");
    assert_eq!(priority_holder(&runner), Some(P0), "CR 117.3c: the caster");
}

/// N5 (unchanged existing behavior). CR 733.1 + CR 733.2: P0 taps a Mountain
/// inside Cabal Coffers' own payment window, then withdraws Coffers, which
/// reverses the activation; nothing triggers, P0 keeps priority, and the passes
/// {P1, P2} stand.
#[test]
fn withdrawn_mana_ability_keeps_the_recorded_passes() {
    let mut coffers = None;
    let mut runner = bolt_window(|scenario, db| {
        coffers = Some(scenario.add_real_card(P0, "Cabal Coffers", Zone::Battlefield, db));
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::Red);
    });
    let coffers = coffers.unwrap();
    runner
        .act(GameAction::ActivateAbility {
            source_id: coffers,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("P0 starts Cabal Coffers with manual payment");
    assert_waiting(
        &runner,
        "ManaAbilityManaPayment",
        "the mana ability's payment window is open",
    );
    // An inner mana ability inside the withdrawn ability's own payment window
    // (built as `pass_turn_survives_manual_payment_and_cancel_inside_a_mana_ability`).
    let mountain = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Mountain" && object.controller == P0)
        .map(|object| object.id)
        .expect("P0 has a Mountain");
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == mountain)
        .expect("the Mountain can pay");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 pays with a Mountain");
    assert_waiting(
        &runner,
        "ManaAbilityManaPayment",
        "the payment window is still open",
    );
    assert_eq!(
        passes(&runner),
        seats(&[P1, P2]),
        "the inner tap placed nothing"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("P0 withdraws the mana ability");
    assert_eq!(priority_holder(&runner), Some(P0), "CR 733.2");
    assert!(!runner.state().objects[&coffers].tapped, "CR 733.1");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(passes(&runner), seats(&[P1, P2]));
}

/// Cryptolith Fragment activated by P0 with `low` at 1 life (and Blood Tyrant
/// when `with_tyrant`); its colour answer finishes the ability and "Each player
/// loses 1 life" removes `low` (CR 704.5a).
fn fragment_board(low: PlayerId, with_tyrant: bool) -> (GameRunner, Option<ObjectId>) {
    let mut ids = None;
    let mut runner = bolt_window(|scenario, db| {
        let fragment = scenario.add_real_card(P0, "Cryptolith Fragment", Zone::Battlefield, db);
        let tyrant =
            with_tyrant.then(|| scenario.add_real_card(P0, "Blood Tyrant", Zone::Battlefield, db));
        scenario.with_life(low, 1);
        ids = Some((fragment, tyrant));
    });
    let (fragment, tyrant) = ids.unwrap();
    // Fixture setup: "This artifact enters tapped."; the row needs it untapped.
    runner
        .state_mut()
        .objects
        .get_mut(&fragment)
        .expect("the Fragment is on the battlefield")
        .tapped = false;
    let index = mana_ability_index(&runner, fragment);
    activate(&mut runner, fragment, index);
    assert_waiting(&runner, "ChooseManaColor", "the Fragment asks for a colour");
    choose_color(&mut runner, ManaType::Green);
    assert!(
        runner.state().players[low.0 as usize].is_eliminated,
        "reach guard: CR 704.5a removed {low:?}"
    );
    assert!(
        !runner.state().players[P0.0 as usize].is_eliminated,
        "reach guard: P0 is still in the game"
    );
    assert_eq!(runner.life(P0), 19, "reach guard: P0 lost 1 life");
    (runner, tyrant)
}

/// N6 (unchanged existing behavior). CR 704.5a + CR 800.4a + CR 117.3c:
/// Cryptolith Fragment activated by P0 while P2 is at 1 life. P2, who did not
/// hold priority, leaves; P0 keeps priority and nothing was placed: P1's pass
/// stands (P2 is no longer among the players who pass), and P0's pass completes
/// the succession. The departure restart is keyed to the activator.
#[test]
fn another_players_departure_keeps_the_activators_surviving_passes() {
    let (mut runner, _) = fragment_board(P2, false);
    assert_kept_passes(&runner, &[P1]);
    pass(&mut runner, P0);
    assert!(
        runner.state().stack.is_empty(),
        "unchanged existing behavior: the earlier passes still count"
    );
    assert_eq!(
        runner.life(P1),
        16,
        "the Bolt resolved after the Fragment's loss"
    );
}

/// V17. CR 704.5a + CR 800.4a + CR 603.3 + CR 117.4: Cryptolith Fragment
/// activated by P0 while P1, the active player and the Bolt's controller, is at
/// 1 life. "Each player loses 1 life" removes P1: the Bolt leaves the stack with
/// it, and Blood Tyrant's "Whenever a player loses the game" trigger is put on
/// the stack in the same settlement, so the stack holds one object before and
/// after. A triggered ability was still placed, so P2's earlier pass was not a
/// pass on it: the sequence restarts, and P0's pass hands priority to P2.
#[test]
fn another_players_departure_does_not_hide_a_trigger_placed_in_the_same_settlement() {
    let (mut runner, tyrant) = fragment_board(P1, true);
    let tyrant = tyrant.unwrap();
    assert!(
        !runner.state().players[P2.0 as usize].is_eliminated,
        "reach guard: P2 is still in the game"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the stack length is unchanged across the settlement"
    );
    assert_eq!(
        top_source(&runner),
        Some(tyrant),
        "reach guard: CR 800.4a removed P1's Bolt and CR 603.3 put Blood Tyrant's \
         trigger on the stack"
    );
    assert_restarted_with(&runner, P0);
    pass(&mut runner, P0);
    assert_eq!(
        priority_holder(&runner),
        Some(P2),
        "CR 117.4: P2 receives priority over the new trigger before it resolves"
    );
    assert_eq!(
        top_source(&runner),
        Some(tyrant),
        "the trigger is still on the stack"
    );
}

/// N10 (unchanged existing behavior). Basal Thrull through the engine-authored
/// `ActivateManaSource`, and (fresh board) Lotus Petal's colour answer, with no
/// observer: nothing is placed and the passes stand.
#[test]
fn mana_source_and_colour_answer_without_a_trigger_keep_the_recorded_passes() {
    let (mut runner, thrull, _) = thrull_board(&[]);
    let action = authored_source_activation(&runner, thrull);
    runner.act(action).expect("P0 activates Basal Thrull");
    assert_eq!(pool_color(&runner, P0, ManaType::Black), 2, "reach guard");
    assert_eq!(runner.state().stack.len(), 1, "reach guard: nothing placed");
    assert_kept_passes(&runner, &[P1, P2]);

    let mut petal = None;
    let mut runner = bolt_window(|scenario, db| {
        petal = Some(scenario.add_real_card(P0, "Lotus Petal", Zone::Battlefield, db));
    });
    activate(&mut runner, petal.unwrap(), 0);
    assert_waiting(&runner, "ChooseManaColor", "Lotus Petal asks for a colour");
    choose_color(&mut runner, ManaType::Green);
    assert_eq!(pool(&runner, P0), 1, "reach guard");
    assert_eq!(runner.state().stack.len(), 1, "reach guard: nothing placed");
    assert_kept_passes(&runner, &[P1, P2]);
}

/// N11 (unchanged existing behavior). Kinnan's type choice without Freyalise's
/// Winds, and Snowfall's accepted optional {U} without Manabarbs: nothing is
/// placed and the passes stand.
#[test]
fn triggered_mana_answers_without_a_trigger_keep_the_recorded_passes() {
    let (runner, _) = kinnan_board(false);
    assert_eq!(runner.state().stack.len(), 1, "reach guard: nothing placed");
    assert_kept_passes(&runner, &[P1, P2]);

    let (runner, _) = snowfall_board(false, true);
    assert_eq!(runner.state().stack.len(), 1, "reach guard: nothing placed");
    assert_kept_passes(&runner, &[P1, P2]);
}
