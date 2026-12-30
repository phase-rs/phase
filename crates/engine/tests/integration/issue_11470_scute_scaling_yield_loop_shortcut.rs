//! Issue #11470: Loop shortcut not offered when a self-copying token loop also has a yield that
//! scales with the copy count.

use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::create_object_from_card_face;
use engine::game::effects::attach::attach_to;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::{add_to_zone, remove_from_zone};
use engine::types::ability::Effect;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, LoopDetectionMode, PendingTriggerSummary};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

use crate::support::{
    accept_shortcut, named_on_battlefield, offered_shortcut_count, repeat_until_shortcut_offered,
    shared_card_db, LoopPromptAnswers,
};

fn identity(triggers: &[PendingTriggerSummary]) -> Vec<usize> {
    (0..triggers.len()).collect()
}

fn reversed(triggers: &[PendingTriggerSummary]) -> Vec<usize> {
    (0..triggers.len()).rev().collect()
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

fn library_size(state: &GameState, player: PlayerId) -> usize {
    state.players[player.0 as usize].library.len()
}

type TriggerOrderFn = fn(&[PendingTriggerSummary]) -> Vec<usize>;

struct ScuteBoard {
    runner: GameRunner,
    scute: ObjectId,
    gardener: ObjectId,
    answers: LoopPromptAnswers<TriggerOrderFn>,
}

/// Scute Swarm, Retreat to Coralhelm, Budoka Gardener and six Forests, with Azorius Chancery in
/// hand, beside `extra`; P1's library holds 300 cards.
fn scute_board(extra: &str, order: TriggerOrderFn, db: &CardDatabase) -> ScuteBoard {
    scute_board_from(Zone::Battlefield, extra, order, db)
}

/// [`scute_board`] with Scute Swarm starting in `zone`.
fn scute_board_from(
    zone: Zone,
    extra: &str,
    order: TriggerOrderFn,
    db: &CardDatabase,
) -> ScuteBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let scute = scenario.add_real_card(P0, "Scute Swarm", zone, db);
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
        scute,
        gardener,
        answers: LoopPromptAnswers {
            untap: Some(gardener),
            bounce: Some(chancery),
            order,
        },
    }
}

/// Performs one repetition of `board` by hand and reads the offer it gets: CR 733.2a, the count
/// is the repetitions its take performs.
fn scute_offer(board: &mut ScuteBoard) -> u32 {
    repeat_until_shortcut_offered(&mut board.runner, board.gardener, 0, &mut board.answers, 1);
    assert!(
        board.runner.state().stack.is_empty(),
        "offered at the end of a repetition"
    );
    let n = offered_shortcut_count(board.runner.state());
    assert!(n >= 2, "the offer repeats the loop: {n}");
    n
}

fn scutes(state: &GameState) -> usize {
    named_on_battlefield(state, "Scute Swarm")
}

/// CR 733.2a + CR 733.2c: beside Doubling Season, each repetition triples the Scutes (Scute Swarm:
/// "create a token that's a copy of this creature"; Doubling Season doubles each token created),
/// so each repetition resolves more than the last; the offer states the repetitions its take
/// performs, and the take performs all of them.
#[test]
fn doubling_season_scute_loop_takes_the_offered_count() {
    let Some(db) = shared_card_db() else { return };
    let mut board = scute_board("Doubling Season", identity, db);
    let n = scute_offer(&mut board);
    let before = scutes(board.runner.state());
    let events = accept_shortcut(&mut board.runner, n);
    assert_eq!(repetitions(&events), n);
    assert_eq!(scutes(board.runner.state()), before * 3usize.pow(n));
}

/// CR 733.2a + CR 733.2c: beside Altar of the Brood ("Whenever another permanent you control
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
    let events = accept_shortcut(&mut board.runner, n);
    assert_eq!(repetitions(&events), n);
    let made = before * (2usize.pow(n) - 1);
    assert_eq!(scutes(board.runner.state()), before + made);
    let milled = made + n as usize;
    assert!(milled < library, "the library outlasts the take");
    assert_eq!(library_size(board.runner.state(), P1), library - milled);
}

/// CR 607.2c + CR 400.7 + CR 733.2c: each copy is a token created with the Scute whose trigger made
/// it. A Scute Swarm that was cast is a later object than each token copy (it changed zones twice),
/// so a take that repeats the template member's reference names an object that never existed.
#[test]
fn a_cast_scute_swarm_links_each_copy_to_its_own_maker() {
    let Some(db) = shared_card_db() else { return };
    let mut board = scute_board_from(Zone::Hand, "Altar of the Brood", identity, db);
    let scute = board.scute;
    board.runner.cast(scute).resolve();
    board.runner.advance_until_stack_empty();
    assert!(board.runner.state().battlefield.contains(&scute));
    let n = scute_offer(&mut board);

    let makers: Vec<ObjectId> = board
        .runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| board.runner.state().objects[id].name == "Scute Swarm")
        .collect();
    let cast_incarnation = board.runner.state().objects[&scute].incarnation;
    assert!(
        makers.iter().any(|id| *id != scute)
            && makers
                .iter()
                .filter(|id| **id != scute)
                .all(|id| board.runner.state().objects[id].incarnation != cast_incarnation),
        "reach: the cast Scute and its token copies differ in incarnation"
    );

    accept_shortcut(&mut board.runner, n);
    let state = board.runner.state();
    let creators: Vec<ObjectId> = state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == "Scute Swarm" && !makers.contains(id))
        .map(|id| {
            let creator = state.objects[id]
                .linked_ability_source
                .unwrap_or_else(|| panic!("{id:?} has no linked source"))
                .creator;
            let maker = &state.objects[&creator.object_id];
            assert_eq!(maker.name, "Scute Swarm");
            assert_eq!(maker.zone, Zone::Battlefield);
            assert_eq!(
                creator.incarnation, maker.incarnation,
                "{id:?} names its maker as it is"
            );
            creator.object_id
        })
        .collect();
    assert_eq!(creators.len(), makers.len() * (2usize.pow(n) - 1));
    for maker in makers {
        assert_eq!(
            creators.iter().filter(|id| **id == maker).count(),
            n as usize,
            "{maker:?} makes one copy each repetition"
        );
    }
}

/// CR 733.2a + CR 733.2c: beside Chatterfang, Squirrel General ("If one or more tokens would be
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
    let events = accept_shortcut(&mut board.runner, n);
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

/// CR 111.1 + CR 733.2c: Midnight Guard ("Whenever another creature enters, untap this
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
    let mut answers = LoopPromptAnswers {
        untap: None,
        bounce: None,
        order: identity,
    };
    repeat_until_shortcut_offered(&mut runner, guard, ability, &mut answers, 1);
    assert!(offered_shortcut_count(runner.state()) >= 5);
    let count = |state: &GameState| {
        (
            named_on_battlefield(state, "Elf Warrior"),
            named_on_battlefield(state, "Squirrel"),
        )
    };
    let (elves, squirrels) = count(runner.state());
    let events = accept_shortcut(&mut runner, 5);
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

/// CR 603.3b + CR 733.2a: Krenko, Mob Boss ("{T}: Create X 1/1 red Goblin creature tokens, where X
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
    let mut answers = LoopPromptAnswers {
        untap: None,
        bounce: None,
        order: reversed,
    };
    repeat_until_shortcut_offered(&mut runner, krenko, 0, &mut answers, 1);
    let recorded = ["Intruder Alarm", "Soul Warden"];
    let confirmed = engine::game::period_confirm::performed_for_tests(runner.state())
        .expect("an offer")
        .expect("the offered period replays");
    assert_eq!(confirmed.len(), 4, "two Goblins enter: {confirmed:?}");
    assert_eq!(confirmed[2..], recorded, "{confirmed:?}");

    let n = offered_shortcut_count(runner.state());
    let (goblins, life) = (
        named_on_battlefield(runner.state(), "Goblin"),
        runner.state().players[0].life,
    );
    let events = accept_shortcut(&mut runner, n);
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
