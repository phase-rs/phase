//! Issue #11470: Loop shortcut not offered when a self-copying token loop also has a yield that
//! scales with the copy count.

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::create_object_from_card_face;
use engine::game::effects::attach::attach_to;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::{add_to_zone, remove_from_zone};
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

use crate::support::shared_card_db;

/// How the driver answers the prompts one repetition raises.
struct Answers {
    /// The creature Retreat to Coralhelm untaps.
    untap: Option<ObjectId>,
    /// The land Azorius Chancery returns.
    bounce: Option<ObjectId>,
    /// An ordering prompt of `n` triggers is answered with `order(n)`.
    order: fn(usize) -> Vec<usize>,
}

fn identity(n: usize) -> Vec<usize> {
    (0..n).collect()
}

fn reversed(n: usize) -> Vec<usize> {
    (0..n).rev().collect()
}

/// Answers prompts until the stack settles at a priority window or a loop shortcut is offered;
/// whether it was offered.
fn settle(runner: &mut GameRunner, answers: &Answers) -> bool {
    for _ in 0..2_000 {
        match runner.state().waiting_for.clone() {
            WaitingFor::LoopShortcut { .. } => return true,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return false,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional effect");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (answers.order)(triggers.len()),
                    })
                    .expect("order the triggers");
            }
            // Retreat to Coralhelm: "You may tap or untap target creature."
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![0] })
                    .expect("choose the tap-or-untap mode");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: answers.untap.map(TargetRef::Object),
                    })
                    .expect("target the creature to untap");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                let land = answers
                    .bounce
                    .filter(|land| cards.contains(land))
                    .unwrap_or(cards[0]);
                runner
                    .act(GameAction::SelectCards { cards: vec![land] })
                    .expect("return the land");
            }
            WaitingFor::ChooseOneOfBranch { branches, .. } => {
                let untap = branches
                    .iter()
                    .position(|branch| {
                        branch
                            .description
                            .as_deref()
                            .is_some_and(|text| text.to_lowercase().contains("untap"))
                    })
                    .expect("an untap branch");
                runner
                    .act(GameAction::ChooseBranch { index: untap })
                    .expect("choose untap");
            }
            other => panic!("unhandled prompt: {other:?}"),
        }
    }
    panic!("the repetition did not settle");
}

/// Activates `source`'s ability `ability_index` and settles; whether a shortcut was offered.
fn repetition(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    answers: &Answers,
) -> bool {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the loop's ability");
    settle(runner, answers)
}

/// Repeats until a shortcut is offered, at most `limit` times; the repetitions performed by hand.
fn until_offered(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    answers: &Answers,
    limit: usize,
) -> usize {
    for performed in 1..=limit {
        if repetition(runner, source, ability_index, answers) {
            return performed;
        }
    }
    panic!("no loop shortcut was offered in {limit} repetitions");
}

/// The count the open offer states.
fn offered_count(state: &GameState) -> u32 {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!(
            "expected a loop shortcut offer, got {:?}",
            state.waiting_for
        );
    };
    match schema.iteration_count {
        IterationCount::Fixed(n) => n,
        IterationCount::WithoutEnd => panic!("the offer states no count"),
    }
}

/// CR 732.2b + CR 732.2c: P0 proposes `n` repetitions and P1 accepts; the take's events.
fn take(runner: &mut GameRunner, n: u32) -> Vec<GameEvent> {
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(n),
            template: None,
        })
        .expect("P0 proposes the shortcut");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::RespondToShortcut { player, .. } if player == P1),
        "P1 responds: {:?}",
        runner.state().waiting_for
    );
    let events = runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("P1 accepts the shortcut")
        .events;
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the take ends with P0's priority: {:?}",
        runner.state().waiting_for
    );
    events
}

/// The repetitions a take performed.
fn repetitions(events: &[GameEvent]) -> u32 {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ShortcutRepetition { repetition, .. } => Some(*repetition),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

fn named_on_battlefield(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == name)
        .count()
}

fn library_size(state: &GameState, player: PlayerId) -> usize {
    state.players[player.0 as usize].library.len()
}

struct ScuteBoard {
    runner: GameRunner,
    gardener: ObjectId,
    answers: Answers,
}

/// Scute Swarm, Retreat to Coralhelm, Budoka Gardener and six Forests, with Azorius Chancery in
/// hand, beside `extra`; P1's library holds 300 cards.
fn scute_board(extra: &str, order: fn(usize) -> Vec<usize>, db: &CardDatabase) -> ScuteBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Retreat to Coralhelm", Zone::Battlefield, db);
    let gardener = scenario.add_real_card(P0, "Budoka Gardener", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let chancery = scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db);
    scenario.add_real_card(P0, extra, Zone::Battlefield, db);
    for _ in 0..300 {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    ScuteBoard {
        runner,
        gardener,
        answers: Answers {
            untap: Some(gardener),
            bounce: Some(chancery),
            order,
        },
    }
}

/// Performs one repetition of `board` by hand and reads the offer it gets: CR 732.2a, the count
/// is the repetitions its take performs.
fn scute_offer(board: &mut ScuteBoard) -> u32 {
    until_offered(&mut board.runner, board.gardener, 0, &board.answers, 1);
    assert!(
        board.runner.state().stack.is_empty(),
        "offered at the end of a repetition"
    );
    let n = offered_count(board.runner.state());
    assert!(n >= 2, "the offer repeats the loop: {n}");
    n
}

fn scutes(state: &GameState) -> usize {
    named_on_battlefield(state, "Scute Swarm")
}

/// CR 732.2a + CR 732.2c: beside Doubling Season, each repetition triples the Scutes (Scute Swarm:
/// "create a token that's a copy of this creature"; Doubling Season doubles each token created),
/// so each repetition resolves more than the last; the offer states the repetitions its take
/// performs, and the take performs all of them.
#[test]
fn doubling_season_scute_loop_takes_the_offered_count() {
    let Some(db) = shared_card_db() else { return };
    let mut board = scute_board("Doubling Season", identity, db);
    let n = scute_offer(&mut board);
    let before = scutes(board.runner.state());
    let events = take(&mut board.runner, n);
    assert_eq!(repetitions(&events), n);
    assert_eq!(scutes(board.runner.state()), before * 3usize.pow(n));
}

/// CR 732.2a + CR 732.2c: beside Altar of the Brood ("Whenever another permanent you control
/// enters, each opponent mills a card."), each repetition doubles the Scutes, and P1 mills one card
/// for Azorius Chancery and one for each Scute it made.
#[test]
fn altar_of_the_brood_scute_loop_mills_for_each_copy_of_the_offered_count() {
    let Some(db) = shared_card_db() else { return };
    let mut board = scute_board("Altar of the Brood", identity, db);
    let n = scute_offer(&mut board);
    let (before, library) = (
        scutes(board.runner.state()),
        library_size(board.runner.state(), P1),
    );
    let events = take(&mut board.runner, n);
    assert_eq!(repetitions(&events), n);
    let made = before * (2usize.pow(n) - 1);
    assert_eq!(scutes(board.runner.state()), before + made);
    let milled = made + n as usize;
    assert!(milled < library, "the library outlasts the take");
    assert_eq!(library_size(board.runner.state(), P1), library - milled);
}

/// CR 732.2a + CR 732.2c: beside Chatterfang, Squirrel General ("If one or more tokens would be
/// created under your control, those tokens plus that many 1/1 green Squirrel creature tokens are
/// created instead."), each repetition doubles the Scutes and makes one Squirrel beside each
/// Scute it makes.
#[test]
fn chatterfang_scute_loop_makes_a_squirrel_per_copy_of_the_offered_count() {
    let Some(db) = shared_card_db() else { return };
    let mut board = scute_board("Chatterfang, Squirrel General", identity, db);
    let n = scute_offer(&mut board);
    let (before, squirrels) = (
        scutes(board.runner.state()),
        named_on_battlefield(board.runner.state(), "Squirrel"),
    );
    let events = take(&mut board.runner, n);
    assert_eq!(repetitions(&events), n);
    let made = before * (2usize.pow(n) - 1);
    assert_eq!(scutes(board.runner.state()), before + made);
    assert_eq!(
        named_on_battlefield(board.runner.state(), "Squirrel"),
        squirrels + made
    );
}

/// Places a real card on the battlefield after build; an Aura is attached separately.
fn place_on_battlefield(
    state: &mut GameState,
    player: PlayerId,
    name: &str,
    db: &CardDatabase,
) -> ObjectId {
    let face = db
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("card '{name}' not found"));
    let id = create_object_from_card_face(state, face, player);
    remove_from_zone(state, id, Zone::Library, player);
    add_to_zone(state, id, Zone::Battlefield, player);
    state.objects.get_mut(&id).unwrap().zone = Zone::Battlefield;
    id
}

/// CR 111.1 + CR 732.2c: Midnight Guard ("Whenever another creature enters, untap this
/// creature.") enchanted with Presence of Gond ("Enchanted creature has "{T}: Create a 1/1 green
/// Elf Warrior creature token.""), beside Chatterfang, makes an Elf Warrior and a Squirrel each
/// repetition, two token classes; an accepted shortcut delivers both, once per repetition.
#[test]
fn a_shortcut_minting_two_token_classes_delivers_both() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let guard = scenario.add_real_card(P0, "Midnight Guard", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Chatterfang, Squirrel General", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let gond = place_on_battlefield(runner.state_mut(), P0, "Presence of Gond", db);
    attach_to(runner.state_mut(), gond, guard);
    let ability = runner.state().objects[&guard]
        .abilities
        .iter()
        .position(|def| matches!(&*def.effect, Effect::Token { .. }))
        .expect("Presence of Gond grants the token ability");
    let answers = Answers {
        untap: None,
        bounce: None,
        order: identity,
    };
    until_offered(&mut runner, guard, ability, &answers, 1);
    assert!(offered_count(runner.state()) >= 5);
    let count = |state: &GameState| {
        (
            named_on_battlefield(state, "Elf Warrior"),
            named_on_battlefield(state, "Squirrel"),
        )
    };
    let (elves, squirrels) = count(runner.state());
    let events = take(&mut runner, 5);
    assert_eq!(repetitions(&events), 5);
    assert_eq!(count(runner.state()), (elves + 5, squirrels + 5));
}

/// The source name of each trigger `events` resolved, in order, with `None` at each resolution of
/// `marker`'s ability, which begins a repetition.
fn resolutions(state: &GameState, events: &[GameEvent], marker: ObjectId) -> Vec<Option<String>> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EffectResolved { source_id, .. } if *source_id == marker => Some(None),
            GameEvent::EffectResolved { source_id, .. } => {
                Some(Some(state.objects[source_id].name.clone()))
            }
            _ => None,
        })
        .collect()
}

/// CR 603.3b + CR 732.2a: Krenko, Mob Boss ("{T}: Create X 1/1 red Goblin creature tokens, where X
/// is the number of Goblins you control.") beside Intruder Alarm ("Whenever a creature enters,
/// untap all creatures.") and Soul Warden ("Whenever another creature enters, you gain 1 life.")
/// doubles its Goblins each repetition, so each ordering prompt holds more triggers than the one
/// the record answered. P0 recorded Soul Warden's trigger beneath Intruder Alarm's, so Alarm's
/// resolved first; the record's two triggers keep that relation in the confirmation's repetition
/// and in every repetition the take performs, and each Goblin gains P0 a life.
#[test]
fn a_grown_ordering_prompt_keeps_the_recorded_order_of_its_triggers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let krenko = scenario.add_real_card(P0, "Krenko, Mob Boss", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Intruder Alarm", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Soul Warden", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let answers = Answers {
        untap: None,
        bounce: None,
        order: reversed,
    };
    until_offered(&mut runner, krenko, 0, &answers, 1);
    let recorded = ["Intruder Alarm", "Soul Warden"];
    let confirmed = engine::game::period_confirm::performed_for_tests(runner.state())
        .expect("an offer")
        .expect("the offered period replays");
    assert_eq!(confirmed.len(), 4, "two Goblins enter: {confirmed:?}");
    assert_eq!(confirmed[2..], recorded, "{confirmed:?}");

    let n = offered_count(runner.state());
    let (goblins, life) = (
        named_on_battlefield(runner.state(), "Goblin"),
        runner.state().players[0].life,
    );
    let events = take(&mut runner, n);
    assert_eq!(repetitions(&events), n);
    let performed = resolutions(runner.state(), &events, krenko);
    let each: Vec<&[Option<String>]> = performed.split(Option::is_none).skip(1).collect();
    assert!(!each.is_empty(), "{performed:?}");
    for repetition in each {
        let last: Vec<_> = repetition[repetition.len() - 2..]
            .iter()
            .map(|name| name.as_deref().unwrap())
            .collect();
        assert_eq!(last, recorded, "{repetition:?}");
    }
    let made = (goblins + 1) * (2usize.pow(n) - 1);
    assert_eq!(
        named_on_battlefield(runner.state(), "Goblin"),
        goblins + made
    );
    assert_eq!(runner.state().players[0].life, life + made as i32);
}
