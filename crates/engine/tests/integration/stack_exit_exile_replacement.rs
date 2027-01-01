use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::engine::apply;
use engine::game::engine_resolve_batch::resolve_all_ready_prefix;
use engine::game::object_reads::Reader;
use engine::game::rehydrate_game_from_card_db;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AdditionalCost, AdditionalCostOrigin, TargetRef};
use engine::types::actions::{GameAction, ResolveAllConsentDecision, ResolveAllScope};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    AutoPassMode, CastPaymentMode, CastingVariant, GameState, PersistedGameState,
    PriorityPassingMode, StackEntryKind, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayHeader, ReplayLog, REPLAY_FORMAT_VERSION, SOLVED_TRIGGER_FORMAT_VERSION,
    STACK_EXIT_EXILE_FORMAT_VERSION, TARGET_LIFE_CHECK_FORMAT_VERSION,
};
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::statics::CastFrequency;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const DAUTHI: &str = "Dauthi Voidwalker";
const KESS: &str = "Kess, Dissident Mage";
const VALGAVOTH: &str = "Valgavoth, Terror Eater";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn board() -> GameScenario {
    board_with_players(2)
}

fn board_with_players(count: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(count, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in (0..count).map(PlayerId) {
        scenario.with_library_top(player, &["Island"; 20]);
        scenario.with_mana_pool(
            player,
            [
                ManaType::Blue,
                ManaType::Red,
                ManaType::Black,
                ManaType::White,
                ManaType::Colorless,
            ]
            .into_iter()
            .flat_map(|kind| (0..8).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
            .collect(),
        );
    }
    scenario
}

fn start(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db());
    runner
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    runner.act(action).expect("legal action").events
}

fn resolve(runner: &mut GameRunner) -> Vec<GameEvent> {
    (0..runner.state().players.len())
        .flat_map(|_| act(runner, GameAction::PassPriority))
        .collect()
}

fn cast_response(runner: &mut GameRunner, response: ObjectId, target: ObjectId) {
    act(runner, GameAction::PassPriority);
    runner.cast(response).target_object(target).commit();
}

fn zone(runner: &GameRunner, card: ObjectId) -> Zone {
    runner.state().objects[&card].zone
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().pending_replacement.is_none());
}

fn replacement_index(
    runner: &GameRunner,
    spell: ObjectId,
    redirect: ObjectId,
    source: ObjectId,
) -> usize {
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidate_count: 2,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected two replacements for the spell's controller, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == spell));
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == redirect));
    candidates
        .iter()
        .position(|candidate| candidate.source_id == source)
        .unwrap()
}

fn choose(
    runner: &mut GameRunner,
    spell: ObjectId,
    redirect: ObjectId,
    source: ObjectId,
) -> Vec<GameEvent> {
    let index = replacement_index(runner, spell, redirect, source);
    act(runner, GameAction::ChooseReplacement { index })
}

fn assert_void(runner: &GameRunner, card: ObjectId, count: u32) {
    assert_eq!(zone(runner, card), Zone::Exile);
    let counters = runner.state().objects[&card].counters(Reader::Outside);
    assert_eq!(
        counters
            .get(&CounterType::Generic("void".into()))
            .copied()
            .unwrap_or(0),
        count
    );
}

fn both_dauthi_choices(runner: GameRunner, spell: ObjectId, dauthi: ObjectId) {
    for (source, counters) in [(spell, 0), (dauthi, 1)] {
        let mut resumed = GameRunner::from_state(runner.state().clone());
        choose(&mut resumed, spell, dauthi, source);
        assert_void(&resumed, spell, counters);
        assert_settled(&resumed);
    }
}

fn reports(events: &[GameEvent], spell: ObjectId) -> Vec<StackResolutionOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id == spell => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect()
}

fn countered(events: &[GameEvent], spell: ObjectId) -> bool {
    events.iter().any(
        |event| matches!(event, GameEvent::SpellCountered { object_id, .. } if *object_id == spell),
    )
}

fn kess_variant(source: ObjectId) -> CastingVariant {
    CastingVariant::GraveyardPermission {
        source,
        frequency: CastFrequency::OncePerTurn,
        slot_type: None,
        graveyard_destination_replacement: Some(Zone::Exile),
    }
}

fn think_twice_board(redirect: &str, response: Option<&str>) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
    let redirect = scenario.add_real_card(P1, redirect, Zone::Battlefield, db());
    let response = response.map(|name| scenario.add_real_card(P1, name, Zone::Hand, db()));
    let mut runner = start(scenario);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    if let Some(response) = response {
        cast_response(&mut runner, response, spell);
    }
    (runner, spell, redirect)
}

#[test]
fn resolving_flashback_spell_lets_its_controller_choose_dauthi() {
    let (mut runner, spell, dauthi) = think_twice_board(DAUTHI, None);
    let drawn = runner.state().library_of(P0)[0];
    runner.resolve_top();
    assert_eq!(zone(&runner, drawn), Zone::Hand);
    both_dauthi_choices(runner, spell, dauthi);
}

#[test]
fn countered_flashback_spell_lets_its_controller_choose_dauthi() {
    let (mut runner, spell, dauthi) = think_twice_board(DAUTHI, Some("Counterspell"));
    let top = runner.state().library_of(P0)[0];
    assert!(countered(&resolve(&mut runner), spell));
    assert_eq!(zone(&runner, top), Zone::Library);
    both_dauthi_choices(runner, spell, dauthi);
}

#[test]
fn countered_flashback_spell_from_an_unstamped_save_is_exiled() {
    let (mut runner, spell, _) = think_twice_board("Grizzly Bears", Some("Counterspell"));
    let state = runner.state_mut();
    assert!(state
        .objects
        .get_mut(&spell)
        .unwrap()
        .cast_occurrence
        .take()
        .is_some());
    state
        .stack
        .iter_mut()
        .find(|entry| entry.id == spell)
        .and_then(|entry| entry.ability_mut())
        .unwrap()
        .set_cast_occurrence_recursive(None);
    let mut restored = restore_choice(&runner);
    assert!(restored.state().objects[&spell].cast_occurrence.is_none());
    assert!(countered(&resolve(&mut restored), spell));
    assert_eq!(zone(&restored, spell), Zone::Exile);
    assert_settled(&restored);
}

fn offer_cipher(
    redirect: Option<&str>,
    permission: CastingVariant,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Last Thoughts", Zone::Graveyard, db());
    let host = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let grant = if permission == CastingVariant::Flashback {
        scenario.add_real_card(P0, "Past in Flames", Zone::Hand, db())
    } else {
        scenario.add_real_card(P0, KESS, Zone::Battlefield, db())
    };
    let redirect = redirect.map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db()));
    let mut runner = start(scenario);
    let variant = if permission == CastingVariant::Flashback {
        runner.cast(grant).commit();
        runner.resolve_top();
        CastingVariant::Flashback
    } else {
        kess_variant(grant)
    };
    let drawn = runner.state().library_of(P0)[0];
    runner.cast(spell).casting_variant(variant).commit();
    let offer = resolve(&mut runner);
    let WaitingFor::CipherEncodeChoice {
        player: P0,
        card_id,
        creatures,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected cipher offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*card_id, spell);
    assert!(creatures.contains(&host));
    assert_eq!(zone(&runner, drawn), Zone::Hand);
    assert!(reports(&offer, spell).is_empty());
    (runner, spell, host, redirect)
}

fn assert_cipher_delivery(
    runner: &GameRunner,
    events: &[GameEvent],
    spell: ObjectId,
    host: ObjectId,
) {
    assert_eq!(zone(runner, spell), Zone::Exile);
    assert!(engine::game::cipher::encoded_cards_on_creature(runner.state(), host).is_empty());
    let exit = events.iter().position(|event| matches!(
        event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Exile, .. } if *object_id == spell
    )).expect("cipher spell moves to exile");
    assert!(reports(&events[..exit], spell).is_empty());
    assert_eq!(
        reports(&events[exit + 1..], spell),
        [StackResolutionOutcome::Resolved]
    );
    assert_settled(runner);
}

#[test]
fn declined_cipher_offer_exiles_a_flashback_spell() {
    let (mut runner, spell, host, _) = offer_cipher(None, CastingVariant::Flashback);
    let events = act(&mut runner, GameAction::CipherEncode { creature: None });
    assert_cipher_delivery(&runner, &events, spell, host);
}

#[test]
fn declined_cipher_offer_competes_with_dauthi() {
    let (mut runner, spell, host, dauthi) = offer_cipher(Some(DAUTHI), CastingVariant::Flashback);
    let dauthi = dauthi.unwrap();
    let decline = act(&mut runner, GameAction::CipherEncode { creature: None });
    assert!(
        reports(&decline, spell).is_empty(),
        "the decline parks the move before reporting"
    );
    for (source, counters) in [(spell, 0), (dauthi, 1)] {
        let mut resumed = GameRunner::from_state(runner.state().clone());
        let events = choose(&mut resumed, spell, dauthi, source);
        assert_void(&resumed, spell, counters);
        assert_cipher_delivery(&resumed, &events, spell, host);
    }
}

#[test]
fn declined_cipher_offer_exiles_a_kess_spell() {
    let (mut runner, spell, host, _) = offer_cipher(None, kess_variant(ObjectId(0)));
    let events = act(&mut runner, GameAction::CipherEncode { creature: None });
    assert_cipher_delivery(&runner, &events, spell, host);
}

fn beacon_board(origin: Zone) -> (GameRunner, ObjectId) {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Beacon of Destruction", origin, db());
    let grant = (origin == Zone::Graveyard)
        .then(|| scenario.add_real_card(P0, "Past in Flames", Zone::Hand, db()));
    let mut runner = start(scenario);
    if let Some(grant) = grant {
        runner.cast(grant).commit();
        runner.resolve_top();
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .target_player(P1)
            .commit();
    } else {
        runner.cast(spell).target_player(P1).commit();
    }
    (runner, spell)
}

#[test]
fn self_shuffling_spell_given_flashback_is_exiled() {
    for (origin, destination) in [(Zone::Hand, Zone::Library), (Zone::Graveyard, Zone::Exile)] {
        let (mut runner, spell) = beacon_board(origin);
        runner.resolve_top();
        assert_eq!(runner.life(P1), 15);
        assert_eq!(zone(&runner, spell), destination);
        assert!(runner.state().resolved_rules_journal.entries().iter().any(|entry| {
            matches!(entry.command.as_ref(), Some(ResolvedRulesCommand::LibraryShuffle(shuffle)) if shuffle.player == P0)
        }));
        assert_settled(&runner);
    }
}

/// How `kess_bolt` casts the Bolt from the graveyard.
#[derive(Clone, Copy)]
enum BoltCast {
    Kess,
    KessWithFlashbackAvailable,
    FlashbackWithKessAvailable,
}

fn kess_bolt(
    counter: Option<&str>,
    redirect: Option<&str>,
    cast: BoltCast,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db());
    let kess = scenario.add_real_card(P0, KESS, Zone::Battlefield, db());
    let grant = match cast {
        BoltCast::Kess => None,
        BoltCast::KessWithFlashbackAvailable | BoltCast::FlashbackWithKessAvailable => {
            Some(scenario.add_real_card(P0, "Past in Flames", Zone::Hand, db()))
        }
    };
    let counter = counter.map(|name| scenario.add_real_card(P1, name, Zone::Hand, db()));
    let redirect = redirect.map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db()));
    let mut runner = start(scenario);
    if let Some(grant) = grant {
        runner.cast(grant).commit();
        runner.resolve_top();
    }
    let variant = match cast {
        BoltCast::Kess | BoltCast::KessWithFlashbackAvailable => kess_variant(kess),
        BoltCast::FlashbackWithKessAvailable => CastingVariant::Flashback,
    };
    runner
        .cast(spell)
        .casting_variant(variant)
        .target_player(P1)
        .commit();
    if let Some(counter) = counter {
        cast_response(&mut runner, counter, spell);
    }
    (runner, spell, redirect)
}

#[test]
fn kess_rider_only_replaces_the_graveyard() {
    for (counter, destination) in [
        ("Memory Lapse", Zone::Library),
        ("Counterspell", Zone::Exile),
    ] {
        let (mut runner, spell, _) = kess_bolt(Some(counter), None, BoltCast::Kess);
        assert!(countered(&resolve(&mut runner), spell));
        assert_eq!(zone(&runner, spell), destination);
        if destination == Zone::Library {
            assert_eq!(runner.state().library_of(P0)[0], spell);
        }
        assert_settled(&runner);
    }
}

#[test]
fn fizzled_flashback_spell_lets_its_controller_choose_dauthi() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Firebolt", Zone::Graveyard, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let unsummon = scenario.add_real_card(P1, "Unsummon", Zone::Hand, db());
    let dauthi = scenario.add_real_card(P1, DAUTHI, Zone::Battlefield, db());
    let mut runner = start(scenario);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .target_object(bears)
        .commit();
    cast_response(&mut runner, unsummon, bears);
    runner.resolve_top();
    assert_eq!(zone(&runner, bears), Zone::Hand);
    assert!(reports(&resolve(&mut runner), spell).is_empty());
    for (source, counters) in [(spell, 0), (dauthi, 1)] {
        let mut resumed = GameRunner::from_state(runner.state().clone());
        let events = choose(&mut resumed, spell, dauthi, source);
        assert_void(&resumed, spell, counters);
        assert_eq!(
            reports(&events, spell),
            [StackResolutionOutcome::AllTargetsIllegal]
        );
        assert_settled(&resumed);
    }
}

#[test]
fn jump_start_and_harmonize_compete_with_dauthi() {
    for (name, variant) in [
        ("Radical Idea", CastingVariant::JumpStart),
        ("Channeled Dragonfire", CastingVariant::Harmonize),
    ] {
        let mut scenario = board();
        let spell = scenario.add_real_card(P0, name, Zone::Graveyard, db());
        let discard = scenario.add_real_card(P0, "Island", Zone::Hand, db());
        let dauthi = scenario.add_real_card(P1, DAUTHI, Zone::Battlefield, db());
        let counter = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db());
        let mut runner = start(scenario);
        runner
            .cast(spell)
            .casting_variant(variant)
            .pay_cost_with(&[discard])
            .target_player(P1)
            .commit();
        cast_response(&mut runner, counter, spell);
        assert!(countered(&resolve(&mut runner), spell));
        both_dauthi_choices(runner, spell, dauthi);
    }
}

#[test]
fn equivalent_exile_redirects_share_one_outcome() {
    for redirect in ["Rest in Peace", "Leyline of the Void"] {
        for response in [None, Some("Counterspell")] {
            let (mut runner, spell, _) = think_twice_board(redirect, response);
            let events = resolve(&mut runner);
            assert_eq!(zone(&runner, spell), Zone::Exile);
            assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), .. } if *object_id == spell)).count(), 1);
            assert_settled(&runner);
        }
        let mut scenario = board();
        scenario.add_real_card(P1, redirect, Zone::Battlefield, db());
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let mut runner = start(scenario);
        runner.cast(bolt).target_player(P1).commit();
        runner.resolve_top();
        assert_eq!(zone(&runner, bolt), Zone::Exile);
        assert_settled(&runner);
    }
}

#[test]
fn spell_controller_chooses_for_another_players_card() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P1, "Commit", Zone::Graveyard, db());
    let plunder = scenario.add_real_card(P0, "Memory Plunder", Zone::Hand, db());
    let dauthi = scenario.add_real_card(P0, DAUTHI, Zone::Battlefield, db());
    let counter = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db());
    let mut runner = start(scenario);
    runner.cast(plunder).target_object(spell).commit();
    runner.resolve_top();
    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
    );
    act(&mut runner, GameAction::ChooseModalFace { back_face: true });
    let memory = &runner.state().objects[&spell];
    assert_eq!(memory.name, "Memory");
    assert_eq!(memory.owner, P1);
    assert_eq!(memory.controller, P0);
    cast_response(&mut runner, counter, spell);
    assert!(countered(&resolve(&mut runner), spell));
    both_dauthi_choices(runner, spell, dauthi);
}

#[test]
fn linked_exile_redirect_still_prompts() {
    let (mut runner, spell, valgavoth) = think_twice_board("Valgavoth, Terror Eater", None);
    runner.resolve_top();
    for (source, linked) in [(spell, false), (valgavoth, true)] {
        let mut resumed = GameRunner::from_state(runner.state().clone());
        choose(&mut resumed, spell, valgavoth, source);
        assert_eq!(zone(&resumed, spell), Zone::Exile);
        assert_eq!(
            resumed
                .state()
                .exile_links
                .iter()
                .any(|link| link.source_id == valgavoth && link.exiled_id == spell),
            linked
        );
        assert_settled(&resumed);
    }
}

fn mass_counter_board() -> (GameRunner, [ObjectId; 2], ObjectId) {
    let mut scenario = board();
    let spells =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db()));
    let dauthi = scenario.add_real_card(P1, DAUTHI, Zone::Battlefield, db());
    let swift = scenario.add_real_card(P1, "Swift Silence", Zone::Hand, db());
    let mut runner = start(scenario);
    for spell in spells {
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .commit();
    }
    act(&mut runner, GameAction::PassPriority);
    runner.cast(swift).commit();
    (runner, spells, dauthi)
}

fn first_counter_choice(runner: &GameRunner, spells: [ObjectId; 2]) -> GameAction {
    let WaitingFor::ReplacementDecisionOrder {
        player: P0,
        objects,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0 to order both decisions, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(objects.len(), spells.len());
    assert!(spells.iter().all(|spell| objects.contains(spell)));
    GameAction::SelectCards {
        cards: vec![spells[0]],
    }
}

fn finish_mass_counter(
    mut runner: GameRunner,
    spells: [ObjectId; 2],
    dauthi: ObjectId,
    first_counters: u32,
) {
    let choices = spells.into_iter().zip([first_counters, 1 - first_counters]);
    for (spell, counters) in choices.clone() {
        let source = if counters == 1 { dauthi } else { spell };
        choose(&mut runner, spell, dauthi, source);
    }
    for (spell, counters) in choices {
        assert_void(&runner, spell, counters);
    }
    assert_eq!(runner.state().players[1].hand.len(), 2);
    assert_settled(&runner);
}

#[test]
fn mass_counter_asks_for_each_flashback_spell() {
    let (mut runner, spells, dauthi) = mass_counter_board();
    let events = resolve(&mut runner);
    assert!(spells.iter().all(|spell| countered(&events, *spell)));
    let choice = first_counter_choice(&runner, spells);
    act(&mut runner, choice);
    finish_mass_counter(runner, spells, dauthi, 0);
}

#[test]
fn redirecting_counters_still_exile_flashback_spells() {
    for (name, destination) in [
        ("Memory Lapse", Zone::Library),
        ("Remand", Zone::Hand),
        ("Spell Crumple", Zone::Library),
    ] {
        let mut scenario = board();
        let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let counter = scenario.add_real_card(P1, name, Zone::Hand, db());
        let mut runner = start(scenario);
        let initial = runner.state().clone();
        let drawn = initial.library_of(P1)[0];
        let assert_tail = |runner: &GameRunner| match name {
            "Remand" => assert_eq!(zone(runner, drawn), Zone::Hand),
            "Spell Crumple" => assert_eq!(runner.state().library_of(P1).back(), Some(&counter)),
            _ => {}
        };
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .commit();
        cast_response(&mut runner, counter, spell);
        assert!(countered(&resolve(&mut runner), spell));
        assert_eq!(zone(&runner, spell), Zone::Exile);
        assert_tail(&runner);
        assert_settled(&runner);

        let mut runner = GameRunner::from_state(initial);
        runner.cast(bolt).target_player(P1).commit();
        cast_response(&mut runner, counter, bolt);
        assert!(countered(&resolve(&mut runner), bolt));
        assert_eq!(zone(&runner, bolt), destination);
        let library = runner.state().library_of(P0);
        match name {
            "Memory Lapse" => assert_eq!(library[0], bolt),
            "Spell Crumple" => assert_eq!(library.back(), Some(&bolt)),
            "Remand" => assert!(runner.state().players[0].hand.contains(&bolt)),
            _ => unreachable!(),
        }
        assert_tail(&runner);
        assert_settled(&runner);
    }
}

/// The exile changes only where the spell goes, so the forecast still says what a counter
/// or a return acts on. Dauthi Voidwalker's effect may do more, so the counter it applies
/// to stays unanswered.
#[test]
fn the_exile_does_not_hide_what_acts_on_a_flashback_spell() {
    for (bystander, response, answered) in [
        ("Grizzly Bears", "Counterspell", true),
        ("Grizzly Bears", "Unsubstantiate", true),
        (DAUTHI, "Counterspell", false),
    ] {
        let (runner, spell, _) = think_twice_board(bystander, Some(response));
        let entry = runner.state().stack.back().expect("the response");
        let acted_on = &stack_entry_node_reach(runner.state(), entry)[0].acted_on;
        assert_eq!(
            acted_on.contains(&TargetRef::Object(spell)),
            answered,
            "{response} beside {bystander}"
        );
    }
}

#[test]
fn bounced_and_tucked_flashback_spells_are_exiled() {
    for (name, destination) in [("Unsubstantiate", Zone::Hand), ("Commit", Zone::Library)] {
        let mut scenario = board();
        let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let response = scenario.add_real_card(P1, name, Zone::Hand, db());
        scenario.add_real_card(P1, DAUTHI, Zone::Battlefield, db());
        let mut runner = start(scenario);
        let initial = runner.state().clone();
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .commit();
        act(&mut runner, GameAction::PassPriority);
        let cast = runner.cast(response).target_object(spell);
        if destination == Zone::Library {
            cast.modal_back_face(false).commit();
        } else {
            cast.commit();
        }
        runner.resolve_top();
        assert_void(&runner, spell, 0);
        assert_settled(&runner);

        let mut runner = GameRunner::from_state(initial);
        runner.cast(bolt).target_player(P1).commit();
        act(&mut runner, GameAction::PassPriority);
        let cast = runner.cast(response).target_object(bolt);
        if destination == Zone::Library {
            cast.modal_back_face(false).commit();
        } else {
            cast.commit();
        }
        runner.resolve_top();
        assert_eq!(zone(&runner, bolt), destination);
        if destination == Zone::Library {
            assert_eq!(runner.state().library_of(P0)[1], bolt);
        }
        assert_settled(&runner);
    }
}

#[test]
fn aether_gust_resumes_the_owners_library_choice_for_a_flashback_spell() {
    for (name, origin, destination) in [
        ("Firebolt", Zone::Graveyard, Zone::Exile),
        ("Lightning Bolt", Zone::Hand, Zone::Library),
    ] {
        let mut scenario = board();
        let spell = scenario.add_real_card(P0, name, origin, db());
        let gust = scenario.add_real_card(P1, "Aether Gust", Zone::Hand, db());
        let mut runner = start(scenario);
        let cast = runner.cast(spell).target_player(P1);
        if origin == Zone::Graveyard {
            cast.casting_variant(CastingVariant::Flashback).commit();
        } else {
            cast.commit();
        }
        cast_response(&mut runner, gust, spell);
        resolve(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TopOrBottomChoice { player: P0, object_id, .. } if object_id == spell
        ));
        act(&mut runner, GameAction::ChooseTopOrBottom { top: false });
        assert_eq!(zone(&runner, spell), destination);
        let library = runner.state().library_of(P0);
        assert_eq!(library.len(), if origin == Zone::Hand { 21 } else { 20 });
        if origin == Zone::Hand {
            assert_eq!(library.back(), Some(&spell));
        }
        assert_settled(&runner);
    }
}

#[test]
fn kess_rider_competes_with_dauthi() {
    let (mut runner, spell, dauthi) = kess_bolt(None, Some(DAUTHI), BoltCast::Kess);
    runner.resolve_top();
    assert_eq!(runner.life(P1), 17);
    both_dauthi_choices(runner, spell, dauthi.unwrap());
}

/// CR 702.27a: the casting-cost authority records paid Buyback as its own
/// origin, not as an aggregate "some optional cost was paid" flag. Paid Buyback
/// returns a normal cast spell to Hand; through Kess its graveyard-only exile
/// rider competes with Buyback under CR 616.1e/f, and both Hand and Exile are
/// selectable destinations.
#[test]
fn paid_buyback_payment_origin_and_kess_destination_choices() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Hand, db());
    let mut runner = start(scenario);
    runner.cast(spell).accept_optional().commit();
    let drawn = runner.state().library_of(P0)[0];
    let [payment] = runner.state().objects[&spell]
        .additional_cost_payments
        .as_slice()
    else {
        panic!("expected one paid additional cost");
    };
    assert_eq!(payment.origin, AdditionalCostOrigin::Buyback);
    let mut recording = ExitRecording::new(restore_choice(&runner));
    recording.resolve();
    assert_eq!(zone(&recording.runner, drawn), Zone::Hand);
    recording.check(spell, Zone::Hand, None);

    for (label, expected_zone) in [
        ("return it to its owner's hand instead.", Zone::Hand),
        ("exile it instead", Zone::Exile),
    ] {
        let mut scenario = board();
        let kess = scenario.add_real_card(P0, KESS, Zone::Battlefield, db());
        let spell = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Graveyard, db());
        let mut runner = start(scenario);
        runner
            .cast(spell)
            .accept_optional()
            .casting_variant(kess_variant(kess))
            .commit();
        let drawn = runner.state().library_of(P0)[0];
        let [payment] = runner.state().objects[&spell]
            .additional_cost_payments
            .as_slice()
        else {
            panic!("expected one paid additional cost");
        };
        assert_eq!(
            payment.origin,
            AdditionalCostOrigin::Buyback,
            "Kess + paid Buyback must record the buyback payment specifically"
        );

        let mut recording = ExitRecording::new(restore_choice(&runner));
        recording.resolve();
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidate_count: 2,
            candidates,
            ..
        } = &recording.runner.state().waiting_for
        else {
            panic!(
                "Kess's graveyard-only rider and paid Buyback must both be offered, got {:?}",
                recording.runner.state().waiting_for
            );
        };
        assert_eq!(candidates.len(), 2);
        let index = candidates
            .iter()
            .position(|candidate| {
                candidate.description.to_ascii_lowercase().ends_with(label)
                    || candidate.description.eq_ignore_ascii_case(label)
            })
            .unwrap_or_else(|| {
                panic!(
                    "no replacement candidate matching {label:?}: {:?}",
                    candidates
                        .iter()
                        .map(|candidate| candidate.description.as_str())
                        .collect::<Vec<_>>()
                )
            });
        recording.act(GameAction::ChooseReplacement { index });
        assert_eq!(
            zone(&recording.runner, spell),
            expected_zone,
            "choice {label:?} must settle in {expected_zone:?}"
        );
        assert_eq!(
            zone(&recording.runner, drawn),
            Zone::Hand,
            "Whispers still resolves and draws before leaving the stack"
        );
        recording.check(spell, expected_zone, Some(1));
    }
}

/// CR 702.27a: a pre-change save recorded a paid Buyback cost under the
/// generic `Other` origin. The v37 decoder must recover the Buyback-specific
/// payment on both the spell object and its stack ability so the resolving
/// spell still returns to its owner's hand.
#[test]
fn legacy_v37_bought_back_spell_migrates_payment_and_returns_to_hand() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Hand, db());
    let mut runner = start(scenario);
    runner.cast(spell).accept_optional().commit();
    let drawn = runner.state().library_of(P0)[0];

    let mut saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let state_json = saved
        .get_mut("state")
        .expect("trusted envelope carries state");
    state_json["resolution_state_version"] = serde_json::Value::from(37);
    fn strip_buyback_origins(value: &mut serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(fields) => {
                let mut stripped = usize::from(
                    fields.get("origin").and_then(serde_json::Value::as_str) == Some("Buyback")
                        && fields.remove("origin").is_some(),
                );
                for child in fields.values_mut() {
                    stripped += strip_buyback_origins(child);
                }
                stripped
            }
            serde_json::Value::Array(items) => items.iter_mut().map(strip_buyback_origins).sum(),
            _ => 0,
        }
    }
    let stripped = strip_buyback_origins(state_json);
    assert!(
        stripped >= 2,
        "object and stack ability ledgers must revert to the legacy Other origin"
    );

    let saved: PersistedGameState = serde_json::from_value(saved).expect("legacy v37 save decodes");
    let restored = saved.into_game_state().expect("legacy v37 save restores");
    let entry = restored
        .stack
        .iter()
        .find(|entry| entry.id == spell)
        .expect("Whispers on stack");
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &entry.kind
    else {
        panic!("expected resolved spell ability");
    };
    assert!(
        ability.context.buyback_paid(),
        "decoder must recover the Buyback payment on the stack spell"
    );
    let [payment] = restored.objects[&spell].additional_cost_payments.as_slice() else {
        panic!("expected one additional-cost payment");
    };
    assert_eq!(payment.origin, AdditionalCostOrigin::Buyback);

    let mut restored = GameRunner::from_state(restored);
    let events = resolve(&mut restored);
    assert_eq!(zone(&restored, spell), Zone::Hand);
    assert_eq!(zone(&restored, drawn), Zone::Hand);
    assert_eq!(reports(&events, spell), [StackResolutionOutcome::Resolved]);
    assert_settled(&restored);
}

/// CR 702.27a + CR 702.34a: flashback's stack-exit exile still takes the
/// card instead of returning it to hand when buyback was also paid; no
/// replacement-ordering choice is raised for the spell.
#[test]
fn bought_back_flashback_spell_exiles_without_buyback_choice() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Graveyard, db());
    let grant = scenario.add_real_card(P0, "Past in Flames", Zone::Hand, db());
    let mut runner = start(scenario);
    runner.cast(grant).commit();
    runner.resolve_top();
    let drawn = runner.state().library_of(P0)[0];

    runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .accept_optional()
        .commit();
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == spell)
        .expect("Whispers on stack");
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &entry.kind
    else {
        panic!("expected resolved spell ability");
    };
    assert!(
        ability.context.buyback_paid(),
        "buyback {{5}} must be recorded as the buyback-specific payment on the flashback cast"
    );
    assert!(
        ability.context.additional_cost_paid,
        "buyback {{5}} also sets the aggregate additional-cost flag"
    );
    let [payment] = runner.state().objects[&spell]
        .additional_cost_payments
        .as_slice()
    else {
        panic!("expected exactly one recorded additional-cost payment");
    };
    assert_eq!(
        payment.origin,
        AdditionalCostOrigin::Buyback,
        "the recorded additional-cost payment must be buyback"
    );

    let events = resolve(&mut runner);
    assert_eq!(zone(&runner, spell), Zone::Exile);
    assert_eq!(zone(&runner, drawn), Zone::Hand);
    assert_eq!(reports(&events, spell), [StackResolutionOutcome::Resolved]);
    assert_settled(&runner);
}

/// CR 702.27a + CR 702.56a + CR 702.56b + CR 614.1a: paying Djinn
/// Illuminatus's granted replicate cost sets the aggregate additional-cost
/// flag but does not pay Buyback. Casting the opponent's Whispers through
/// Jetsam with replicate paid and buyback declined must make a copy and exile
/// the original through Jetsam's rider without offering Buyback's Hand choice.
#[test]
fn replicated_whispers_without_buyback_is_copied_then_exiled_without_hand_choice() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Djinn Illuminatus", Zone::Battlefield, db());
    let jetsam = scenario.add_real_card(P0, "Jetsam", Zone::Hand, db());
    let whispers = scenario.add_real_card(P1, "Whispers of the Muse", Zone::Graveyard, db());
    let mut runner = start(scenario);
    let commit = runner.cast(jetsam).modal_back_face(false).commit();
    let mut events = commit.events().to_vec();
    assert_eq!(
        commit.state().objects[&jetsam].zone,
        Zone::Stack,
        "Jetsam must be on the stack before priority passes"
    );
    drop(commit);
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ) {
            break;
        }
        events.extend(act(&mut runner, GameAction::PassPriority));
    }
    let WaitingFor::EffectZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Jetsam must open its opponent-graveyard offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        cards.contains(&whispers),
        "Whispers of the Muse must be offered from P1's graveyard: {cards:?}"
    );
    events.extend(act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![whispers],
        },
    ));

    let mut paid_replicate = false;
    let mut declined_buyback = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalCostChoice {
                player: P0,
                origin,
                times_kicked,
                cost,
                ..
            } => {
                if origin == AdditionalCostOrigin::Replicate {
                    let pay = times_kicked == 0;
                    if pay {
                        paid_replicate = true;
                    }
                    events.extend(act(
                        &mut runner,
                        GameAction::DecideOptionalCost {
                            index: if pay { 0 } else { 1 },
                        },
                    ));
                } else {
                    assert_eq!(
                        origin,
                        AdditionalCostOrigin::Other,
                        "the only legacy optional cost here is Whispers' Buyback"
                    );
                    assert!(matches!(cost, AdditionalCost::Optional { .. }));
                    assert!(!declined_buyback, "Buyback must be offered exactly once");
                    declined_buyback = true;
                    events.extend(act(
                        &mut runner,
                        GameAction::DecideOptionalCost { index: 1 },
                    ));
                }
            }
            WaitingFor::ManaPayment { .. } => {
                events.extend(act(&mut runner, GameAction::PassPriority));
            }
            WaitingFor::Priority { .. } => break,
            other => {
                panic!("unexpected waiting state while casting replicated Whispers: {other:?}")
            }
        }
    }
    assert!(
        paid_replicate,
        "replicate {{U}} must be offered and paid once"
    );
    assert!(
        declined_buyback,
        "buyback {{5}} must be offered and declined"
    );

    let original = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == whispers)
        .expect("original Whispers on the stack");
    let StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &original.kind
    else {
        panic!("expected the original Whispers spell ability on the stack");
    };
    assert!(
        ability.context.additional_cost_paid,
        "paying replicate sets the aggregate additional-cost flag"
    );
    assert!(
        !ability.context.buyback_paid(),
        "replicate payment must not be recorded as paid Buyback"
    );
    assert_eq!(
        ability
            .context
            .instance_payment_count(AdditionalCostOrigin::Replicate),
        1,
        "one replicate payment must be recorded under its own origin"
    );
    assert_eq!(
        runner.state().objects[&whispers]
            .additional_cost_payments
            .iter()
            .map(|payment| payment.origin)
            .collect::<Vec<_>>(),
        vec![AdditionalCostOrigin::Replicate],
        "the original spell's payment ledger must contain replicate, not buyback"
    );

    let mut copied = false;
    for _ in 0..32 {
        if copied {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                events.extend(act(&mut runner, GameAction::PassPriority));
                copied = events.iter().any(|event| {
                    matches!(
                        event,
                        GameEvent::SpellCopied { original_id, .. } if *original_id == whispers
                    )
                });
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                events.extend(act(
                    &mut runner,
                    GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    },
                ));
            }
            WaitingFor::ReplacementChoice { candidates, .. } => panic!(
                "unpaid Buyback must not be offered as a Hand replacement: {:?}",
                candidates
                    .iter()
                    .map(|candidate| candidate.description.as_str())
                    .collect::<Vec<_>>()
            ),
            other => panic!("unexpected state while resolving replicate: {other:?}"),
        }
    }
    assert!(
        copied,
        "paying replicate must create a copy and emit SpellCopied"
    );

    for _ in 0..64 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty()
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                events.extend(act(&mut runner, GameAction::PassPriority));
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                events.extend(act(
                    &mut runner,
                    GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    },
                ));
            }
            WaitingFor::ReplacementChoice { candidates, .. } => panic!(
                "original Whispers was not bought back; no Hand/Exile choice may be offered: {:?}",
                candidates
                    .iter()
                    .map(|candidate| candidate.description.as_str())
                    .collect::<Vec<_>>()
            ),
            other => panic!("unexpected state while resolving copied Whispers: {other:?}"),
        }
    }
    assert_settled(&runner);
    assert_eq!(
        zone(&runner, whispers),
        Zone::Exile,
        "Jetsam's cast-this-way rider exiles the original Whispers"
    );
    assert!(
        !runner.state().players[1].hand.contains(&whispers),
        "unpaid Buyback must not return Whispers to its owner's hand"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        2,
        "the original resolve and its replicate copy each draw one card"
    );
}

#[test]
fn version_22_replays_buyback_cast_and_resolved_in_one_action() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Graveyard, db());
    scenario.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db());
    let fodder = (0..3)
        .map(|_| scenario.add_real_card(P0, "Island", Zone::Graveyard, db()))
        .collect::<Vec<_>>();
    let mut runner = start(scenario);
    for player in [P0, P1] {
        let boundary = runner.state().auto_pass_boundary(player);
        apply(
            runner.state_mut(),
            player,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::AutoPass,
                boundary: Some(boundary),
            },
        )
        .unwrap();
    }
    let mut recording = ExitRecording::new(runner);
    let card_id = recording.runner.state().objects[&spell].card_id;
    recording.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    let terminal_events = loop {
        let action = match &recording.runner.state().waiting_for {
            WaitingFor::CastingVariantChoice { options, .. } => GameAction::ChooseCastingVariant {
                index: options
                    .iter()
                    .position(|option| option.variant == CastingVariant::Escape)
                    .unwrap(),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: fodder.clone(),
            },
            other => panic!("expected a casting choice, got {other:?}"),
        };
        let events = recording.act(action);
        if reports(&events, spell) == [StackResolutionOutcome::Resolved] {
            break events;
        }
    };
    assert!(terminal_events.iter().any(|event| matches!(
        event, GameEvent::SpellCast { object_id, .. } if *object_id == spell
    )));
    recording.check(spell, Zone::Hand, None);
}

#[test]
fn version_22_replays_casualty_paid_and_buyback_declined() {
    let mut scenario = board();
    scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db());
    let sacrifice = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let spell = scenario.add_real_card(P0, "Whispers of the Muse", Zone::Hand, db());
    let mut recording = ExitRecording::new(start(scenario));
    let card_id = recording.runner.state().objects[&spell].card_id;
    recording.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    let mut declined_buyback = false;
    let mut paid_casualty = false;
    while let WaitingFor::OptionalCostChoice { origin, cost, .. } =
        &recording.runner.state().waiting_for
    {
        match origin {
            AdditionalCostOrigin::Casualty => {
                assert!(!paid_casualty);
                recording.act(GameAction::DecideOptionalCost { index: 0 });
                assert!(matches!(&recording.runner.state().waiting_for,
                    WaitingFor::PayCost { choices, .. } if choices.contains(&sacrifice)));
                recording.act(GameAction::SelectCards {
                    cards: vec![sacrifice],
                });
                paid_casualty = true;
            }
            _ => {
                assert!(!declined_buyback);
                assert!(matches!(
                    cost,
                    AdditionalCost::Optional {
                        cost: AbilityCost::Mana { .. },
                        ..
                    }
                ));
                recording.act(GameAction::DecideOptionalCost { index: 1 });
                declined_buyback = true;
            }
        }
    }
    assert!(paid_casualty && declined_buyback);
    assert_eq!(zone(&recording.runner, sacrifice), Zone::Graveyard);
    assert_eq!(zone(&recording.runner, spell), Zone::Stack);
    assert!(recording.resolve().iter().any(|event| matches!(
        event, GameEvent::SpellCopied { original_id, .. } if *original_id == spell
    )));
    recording.resolve();
    recording.resolve();
    recording.check(spell, Zone::Graveyard, None);
}

#[test]
fn the_selected_permission_decides_the_rule() {
    for (permission, end) in [
        (BoltCast::KessWithFlashbackAvailable, Zone::Library),
        (BoltCast::FlashbackWithKessAvailable, Zone::Exile),
    ] {
        let (mut runner, spell, _) = kess_bolt(Some("Memory Lapse"), None, permission);
        assert!(countered(&resolve(&mut runner), spell));
        assert_eq!(zone(&runner, spell), end);
        if end == Zone::Library {
            assert_eq!(runner.state().library_of(P0)[0], spell);
        }
        assert_settled(&runner);
    }
}

fn escaped_bolt(redirect: Option<&str>) -> (GameRunner, ObjectId) {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db());
    scenario.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db());
    let fodder: Vec<_> = (0..3)
        .map(|_| scenario.add_real_card(P0, "Island", Zone::Graveyard, db()))
        .collect();
    if let Some(redirect) = redirect {
        scenario.add_real_card(P1, redirect, Zone::Battlefield, db());
    }
    let mut runner = start(scenario);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Escape)
        .pay_cost_with(&fodder)
        .target_player(P1)
        .commit();
    assert!(fodder
        .iter()
        .all(|card| zone(&runner, *card) == Zone::Exile));
    (runner, spell)
}

#[test]
fn spells_without_the_rule_do_not_prompt() {
    for redirect in [None, Some(DAUTHI)] {
        let (escaped, spell) = escaped_bolt(redirect);
        let mut scenario = board();
        let normal = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        if let Some(redirect) = redirect {
            scenario.add_real_card(P1, redirect, Zone::Battlefield, db());
        }
        let mut runner = start(scenario);
        runner.cast(normal).target_player(P1).commit();
        for (mut runner, spell) in [(runner, normal), (escaped, spell)] {
            runner.resolve_top();
            assert_eq!(runner.life(P1), 17);
            if redirect.is_some() {
                assert_void(&runner, spell, 1);
            } else {
                assert_eq!(zone(&runner, spell), Zone::Graveyard);
            }
            assert_settled(&runner);
        }
    }
}

#[test]
fn recast_does_not_inherit_the_flashback_record() {
    let mut scenario = board();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
    let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db());
    let regrowth = scenario.add_real_card(P0, "Regrowth", Zone::Hand, db());
    let counters = ["Counterspell", "Counterspell"]
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db()));
    let mut runner = start(scenario);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    let old_incarnation = runner.state().objects[&spell].incarnation;
    cast_response(&mut runner, counters[0], spell);
    runner.resolve_top();
    assert_eq!(zone(&runner, spell), Zone::Exile);
    assert!(runner.state().departed_stack_spells[&spell].contains_key(&old_incarnation));
    runner.cast(pull).target_object(spell).commit();
    runner.resolve_top();
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    runner.cast(regrowth).target_object(spell).commit();
    runner.resolve_top();
    assert_eq!(zone(&runner, spell), Zone::Hand);
    runner.cast(spell).commit();
    assert_ne!(runner.state().objects[&spell].incarnation, old_incarnation);
    cast_response(&mut runner, counters[1], spell);
    runner.resolve_top();
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    assert_settled(&runner);
}

#[test]
fn aether_tradewinds_returns_both_targeted_permanents() {
    let mut scenario = board();
    let own = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let opponent = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let tradewinds = scenario.add_real_card(P0, "Aether Tradewinds", Zone::Hand, db());
    let mut runner = start(scenario);
    runner
        .cast(tradewinds)
        .target_objects(&[own, opponent])
        .commit();
    let events = resolve(&mut runner);
    for (card, other) in [(own, opponent), (opponent, own)] {
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Hand, record }
            if *object_id == card && record.co_departed.contains(&other)
        )));
    }
    assert!(runner.state().players[0].hand.contains(&own));
    assert!(runner.state().players[1].hand.contains(&opponent));
    assert_settled(&runner);
}

#[test]
fn a_copy_of_a_flashback_spell_goes_to_the_graveyard() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db());
    let mut runner = start(scenario);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    runner.cast(twincast).target_object(spell).commit();
    resolve(&mut runner);
    let copy = runner.state().stack.back().unwrap().id;
    let drawn = runner.state().library_of(P0)[0];
    let events = resolve(&mut runner);
    assert_eq!(zone(&runner, drawn), Zone::Hand);
    assert!(events.iter().any(|event| matches!(
        event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Stack), to: Zone::Graveyard, .. }
        if *object_id == copy
    )));
    assert!(!runner.state().objects.contains_key(&copy));
    let drawn = runner.state().library_of(P0)[0];
    resolve(&mut runner);
    assert_eq!(zone(&runner, drawn), Zone::Hand);
    assert_eq!(zone(&runner, spell), Zone::Exile);
    assert_settled(&runner);
}

fn restore_choice(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let saved: PersistedGameState = serde_json::from_slice(&json).unwrap();
    let restored = saved
        .into_game_state()
        .expect("the stack state survives a save");
    assert_eq!(restored.waiting_for, runner.state().waiting_for);
    GameRunner::from_state(restored)
}

#[test]
fn parked_choice_survives_a_save() {
    for response in [None, Some("Counterspell")] {
        let (mut runner, spell, dauthi) = think_twice_board(DAUTHI, response);
        runner.resolve_top();
        both_dauthi_choices(restore_choice(&runner), spell, dauthi);
    }

    let (mut runner, spells, dauthi) = mass_counter_board();
    runner.resolve_top();
    let choice = first_counter_choice(&runner, spells);
    act(&mut runner, choice);
    for counters in [0, 1] {
        finish_mass_counter(restore_choice(&runner), spells, dauthi, counters);
    }

    let (mut runner, spell, host, dauthi) = offer_cipher(Some(DAUTHI), CastingVariant::Flashback);
    let dauthi = dauthi.unwrap();
    act(&mut runner, GameAction::CipherEncode { creature: None });
    for (source, counters) in [(spell, 0), (dauthi, 1)] {
        let mut restored = restore_choice(&runner);
        let events = choose(&mut restored, spell, dauthi, source);
        assert_void(&restored, spell, counters);
        assert_cipher_delivery(&restored, &events, spell, host);
    }
}

struct ExitRecording {
    runner: GameRunner,
    initial: GameState,
    log: ReplayLog,
}

impl ExitRecording {
    fn new(runner: GameRunner) -> Self {
        let initial = runner.state().clone();
        let log = ReplayLog::new(ReplayHeader {
            format_config: initial.format_config.clone(),
            match_config: initial.match_config,
            player_count: initial.players.len().try_into().unwrap(),
            first_player: Some(0),
            seed: initial.rng_seed,
            deck_data: None,
            accepted_registrations: None,
        });
        Self {
            runner,
            initial,
            log,
        }
    }

    fn act(&mut self, action: GameAction) -> Vec<GameEvent> {
        let actor = self
            .runner
            .state()
            .waiting_for
            .acting_player()
            .expect("a recorded actor");
        let events = act(&mut self.runner, action.clone());
        self.log.push_action_with_events(actor, action, &events);
        events
    }

    fn resolve(&mut self) -> Vec<GameEvent> {
        (0..self.runner.state().players.len())
            .flat_map(|_| self.act(GameAction::PassPriority))
            .collect()
    }

    fn assert_refused(player: &mut ReplayPlayer, index: u32, version: u32) {
        player.seek(index).expect("unaffected prefix replays");
        let Err(ReplayError::Desync {
            index: actual,
            message,
        }) = player.seek(index + 1)
        else {
            panic!("format {version} should stop at action {index}");
        };
        assert_eq!(actual, index);
        assert!(
            message.contains(&format!("version {STACK_EXIT_EXILE_FORMAT_VERSION}")),
            "{message}"
        );
    }

    fn check(self, spell: ObjectId, destination: Zone, refused_at: Option<u32>) {
        assert_settled(&self.runner);
        assert_eq!(zone(&self.runner, spell), destination);
        for version in [
            TARGET_LIFE_CHECK_FORMAT_VERSION,
            SOLVED_TRIGGER_FORMAT_VERSION,
            REPLAY_FORMAT_VERSION,
        ] {
            let mut log = self.log.clone();
            log.format_version = Some(version);
            let mut player = ReplayPlayer::from_test_checkpoint(log, self.initial.clone());
            if let Some(index) = refused_at.filter(|_| version < STACK_EXIT_EXILE_FORMAT_VERSION) {
                Self::assert_refused(&mut player, index, version);
            } else {
                let replayed = player
                    .seek(player.len())
                    .expect("unaffected recording replays");
                assert_eq!(replayed.objects[&spell].zone, destination);
                assert_eq!(
                    replayed.objects[&spell].counters(Reader::Outside),
                    self.runner.state().objects[&spell].counters(Reader::Outside)
                );
                assert!(replayed.stack.is_empty());
                assert!(replayed.pending_replacement.is_none());
                assert_eq!(replayed.waiting_for, self.runner.state().waiting_for);
            }
        }
    }
}

#[test]
fn older_recordings_are_refused_where_the_result_changed() {
    let (runner, spell, dauthi) = think_twice_board(DAUTHI, None);
    let mut recording = ExitRecording::new(runner);
    recording.resolve();
    let index = replacement_index(&recording.runner, spell, dauthi, spell);
    recording.act(GameAction::ChooseReplacement { index });
    assert_void(&recording.runner, spell, 0);
    recording.check(spell, Zone::Exile, Some(1));
}

#[test]
fn older_recordings_are_refused_at_the_mass_counter_decision_order() {
    let (runner, spells, dauthi) = mass_counter_board();
    let mut recording = ExitRecording::new(runner);
    let events = recording.resolve();
    assert!(spells.iter().all(|spell| countered(&events, *spell)));
    let choice = first_counter_choice(&recording.runner, spells);
    recording.act(choice);
    for (spell, source) in [(spells[0], spells[0]), (spells[1], dauthi)] {
        let index = replacement_index(&recording.runner, spell, dauthi, source);
        recording.act(GameAction::ChooseReplacement { index });
    }

    let mut legacy_log = recording.log.clone();
    legacy_log.format_version = Some(TARGET_LIFE_CHECK_FORMAT_VERSION);
    let mut legacy = ReplayPlayer::from_test_checkpoint(legacy_log, recording.initial.clone());
    ExitRecording::assert_refused(&mut legacy, 1, TARGET_LIFE_CHECK_FORMAT_VERSION);

    let mut current = ReplayPlayer::from_test_checkpoint(recording.log, recording.initial);
    let replayed = current
        .seek(current.len())
        .expect("current recording replays");
    let replayed = GameRunner::from_state(replayed.clone());
    assert_void(&replayed, spells[0], 0);
    assert_void(&replayed, spells[1], 1);
    assert_eq!(replayed.state().players[1].hand.len(), 2);
    assert_settled(&replayed);
}

#[test]
fn older_recordings_are_refused_while_a_different_players_choice_is_published() {
    let p2 = PlayerId(2);
    let mut scenario = board_with_players(3);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let flashback = scenario.add_real_card(P1, "Think Twice", Zone::Graveyard, db());
    let swift = scenario.add_real_card(p2, "Swift Silence", Zone::Hand, db());
    let dauthi = scenario.add_real_card(p2, DAUTHI, Zone::Battlefield, db());
    scenario.add_real_card(p2, VALGAVOTH, Zone::Battlefield, db());
    let mut runner = start(scenario);
    runner.cast(bolt).target_player(p2).commit();
    act(&mut runner, GameAction::PassPriority);
    runner
        .cast(flashback)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    act(&mut runner, GameAction::PassPriority);
    runner.cast(swift).commit();
    let mut recording = ExitRecording::new(runner);
    recording.resolve();
    // CR 616.1 + CR 101.4: the active player's two printed redirects are
    // offered first, with the next player's flashback decision still held.
    let waiting = &recording.runner.state().waiting_for;
    assert!(matches!(
        waiting, WaitingFor::ReplacementChoice { player: P0, candidates, .. }
        if candidates.len() == 2 && candidates.iter().all(|candidate| candidate.source_id != flashback)
    ));
    assert!(recording
        .runner
        .state()
        .active_batch_delivery()
        .and_then(|batch| batch.staged.as_ref())
        .is_some_and(|staged| staged.members.iter().any(|member| {
            member.identity.object_id == flashback && member.held_decision.is_some()
        })));
    let mut legacy_log = recording.log.clone();
    legacy_log.format_version = Some(SOLVED_TRIGGER_FORMAT_VERSION);
    let mut legacy = ReplayPlayer::from_test_checkpoint(legacy_log, recording.initial.clone());
    ExitRecording::assert_refused(&mut legacy, 2, SOLVED_TRIGGER_FORMAT_VERSION);
    let drawn: Vec<_> = recording
        .runner
        .state()
        .library_of(p2)
        .iter()
        .take(2)
        .copied()
        .collect();
    for spell in [bolt, flashback] {
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &recording.runner.state().waiting_for
        else {
            panic!("expected the next spell's replacement choice");
        };
        assert_eq!(*player, if spell == bolt { P0 } else { P1 });
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == dauthi)
            .expect("Dauthi offers a void counter");
        recording.act(GameAction::ChooseReplacement { index });
    }
    for spell in [bolt, flashback] {
        assert_void(&recording.runner, spell, 1);
    }
    assert_eq!(recording.runner.state().players[2].hand.len(), 2);
    assert!(drawn
        .iter()
        .all(|card| zone(&recording.runner, *card) == Zone::Hand));
    recording.check(flashback, Zone::Exile, Some(2));
}

#[test]
fn older_recordings_are_refused_at_the_resolve_all_stack_exit_choice() {
    let (mut runner, spell, dauthi) = think_twice_board(DAUTHI, None);
    // The requester is the last player to pass. If the prefix stops at the
    // impending choice, its auto-pass remainder can still reach the choice.
    act(&mut runner, GameAction::PassPriority);
    for player in [P0, P1] {
        runner.state_mut().auto_pass.insert(
            player,
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
        );
    }
    act(
        &mut runner,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Shared,
        },
    );
    let WaitingFor::ResolveAllConsent { epoch, .. } = runner.state().waiting_for else {
        panic!("expected consent, got {:?}", runner.state().waiting_for);
    };
    // Construct the legacy Ready state. Current consent captures a baseline
    // and starts a shared session. The prefix reader being tested takes the
    // older form, with no baseline and an empty live auto-pass map at Ready.
    runner
        .state_mut()
        .resolve_all_consent_run
        .as_mut()
        .unwrap()
        .auto_pass_baseline = None;
    runner.state_mut().auto_pass.remove(&P1);
    let mut recording = ExitRecording::new(runner);
    recording.act(GameAction::RespondResolveAllConsent {
        epoch,
        decision: ResolveAllConsentDecision::Grant,
    });
    assert!(matches!(
        recording.runner.state().waiting_for,
        WaitingFor::ResolveAllReady { .. }
    ));
    resolve_all_ready_prefix(recording.runner.state_mut(), P1)
        .expect("recorded Resolve All boundary");
    recording.log.push_resolve_all_boundary(P1);
    let index = replacement_index(&recording.runner, spell, dauthi, spell);
    recording.act(GameAction::ChooseReplacement { index });
    assert_void(&recording.runner, spell, 0);
    recording.check(spell, Zone::Exile, Some(0));
}

#[test]
fn older_recordings_are_refused_when_a_graveyard_spell_changes_destination() {
    for variant in [CastingVariant::Flashback, kess_variant(ObjectId(0))] {
        let (runner, spell, host, _) = offer_cipher(None, variant);
        let mut recording = ExitRecording::new(runner);
        let events = recording.act(GameAction::CipherEncode { creature: None });
        assert_cipher_delivery(&recording.runner, &events, spell, host);
        recording.check(spell, Zone::Exile, Some(0));
    }
    let (runner, spell) = beacon_board(Zone::Graveyard);
    let mut recording = ExitRecording::new(runner);
    recording.resolve();
    assert_eq!(recording.runner.life(P1), 15);
    recording.check(spell, Zone::Exile, Some(1));

    let (runner, spell, _) = kess_bolt(Some("Memory Lapse"), None, BoltCast::Kess);
    let mut recording = ExitRecording::new(runner);
    assert!(countered(&recording.resolve(), spell));
    assert_eq!(recording.runner.state().library_of(P0)[0], spell);
    recording.check(spell, Zone::Library, Some(1));
}

#[test]
fn older_recordings_distinguish_copies_of_hinder_and_counterspell() {
    for name in ["Hinder", "Counterspell"] {
        let mut scenario = board();
        scenario.add_real_card(P0, "Hinder", Zone::Library, db());
        let spell = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
        let counter = scenario.add_real_card(P1, name, Zone::Hand, db());
        let twincast = scenario.add_real_card(P1, "Twincast", Zone::Hand, db());
        let mut runner = start(scenario);
        runner.cast(spell).target_player(P1).commit();
        cast_response(&mut runner, counter, spell);
        runner.cast(twincast).target_object(counter).commit();
        let mut recording = ExitRecording::new(runner);
        recording.resolve();
        assert!(matches!(
            recording.runner.state().waiting_for,
            WaitingFor::CopyRetarget { player: P1, .. }
        ));
        recording.act(GameAction::KeepAllCopyTargets);
        let copy = recording
            .runner
            .state()
            .stack
            .back()
            .expect("copy of counter")
            .id;
        assert_ne!(copy, counter);
        let events = recording.resolve();
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCountered { object_id, countered_by, .. }
                if *object_id == spell && *countered_by == copy
        )));
        assert!(!recording.runner.state().objects.contains_key(&copy));
        if name == "Hinder" {
            recording.log.format_version = Some(TARGET_LIFE_CHECK_FORMAT_VERSION);
            let mut legacy = ReplayPlayer::from_test_checkpoint(recording.log, recording.initial);
            ExitRecording::assert_refused(&mut legacy, 4, TARGET_LIFE_CHECK_FORMAT_VERSION);
        } else {
            recording.resolve();
            recording.check(spell, Zone::Graveyard, None);
        }
    }
}

#[test]
fn older_recordings_stop_at_wrexials_cast_from_another_graveyard() {
    let mut scenario = board();
    let secrets = scenario.add_real_card(P0, "Secrets of the Dead", Zone::Battlefield, db());
    let wrexial = scenario.add_real_card(P0, "Wrexial, the Risen Deep", Zone::Battlefield, db());
    let stolen = scenario.add_real_card(P1, "Revitalize", Zone::Graveyard, db());
    let mut runner = start(scenario);
    runner
        .state_mut()
        .objects
        .get_mut(&wrexial)
        .unwrap()
        .summoning_sick = false;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(wrexial, AttackTarget::Player(P1))])
        .unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).unwrap();
    }
    runner.combat_damage();
    assert_eq!(runner.life(P1), 15);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(stolen)),
            },
        );
    }
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    let mut recording = ExitRecording::new(runner);
    let events = recording.act(GameAction::DecideOptionalEffect { accept: true });
    assert!(events.iter().any(|event| matches!(
        event, GameEvent::SpellCast { object_id, controller: P0, .. } if *object_id == stolen
    )));
    assert!(recording
        .runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.source_id != secrets));
    recording.log.format_version = Some(TARGET_LIFE_CHECK_FORMAT_VERSION);
    let mut legacy = ReplayPlayer::from_test_checkpoint(recording.log, recording.initial);
    ExitRecording::assert_refused(&mut legacy, 0, TARGET_LIFE_CHECK_FORMAT_VERSION);

    let mut scenario = board();
    let secrets = scenario.add_real_card(P0, "Secrets of the Dead", Zone::Battlefield, db());
    let own = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
    let mut recording = ExitRecording::new(start(scenario));
    let card_id = recording.runner.state().objects[&own].card_id;
    recording.act(GameAction::CastSpell {
        object_id: own,
        card_id,
        targets: Vec::new(),
        payment_mode: CastPaymentMode::Auto,
    });
    if let WaitingFor::CastingVariantChoice { options, .. } = &recording.runner.state().waiting_for
    {
        let index = options
            .iter()
            .position(|option| option.variant == CastingVariant::Flashback)
            .unwrap();
        recording.act(GameAction::ChooseCastingVariant { index });
    }
    assert!(recording
        .runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == secrets));
    recording.resolve();
    recording.resolve();
    recording.check(own, Zone::Exile, None);
}

#[test]
fn older_recordings_replay_when_the_stack_exit_result_is_unchanged() {
    for (redirect, response) in [
        (None, None),
        (Some("Rest in Peace"), None),
        (None, Some("Counterspell")),
        (None, Some("Power Sink")),
    ] {
        let mut scenario = board();
        let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
        if let Some(redirect) = redirect {
            scenario.add_real_card(P1, redirect, Zone::Battlefield, db());
        }
        let response =
            response.map(|name| (name, scenario.add_real_card(P1, name, Zone::Hand, db())));
        let land = (response.is_some_and(|(name, _)| name == "Power Sink"))
            .then(|| scenario.add_basic_land(P0, ManaColor::Blue));
        let mut runner = start(scenario);
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .commit();
        if let Some((name, id)) = response {
            act(&mut runner, GameAction::PassPriority);
            let cast = runner.cast(id).target_object(spell);
            if name == "Power Sink" {
                cast.x(1).commit();
            } else {
                cast.commit();
            }
        }
        let mut recording = ExitRecording::new(runner);
        let events = recording.resolve();
        match response.map(|(name, _)| name) {
            Some("Power Sink") => {
                let land = land.unwrap();
                assert!(!recording.runner.state().objects[&land].tapped);
                assert!(!recording.runner.state().players[0].mana_pool.is_empty());
                assert!(matches!(
                    recording.runner.state().waiting_for,
                    WaitingFor::UnlessPayment { player: P0, .. }
                ));
                assert!(countered(
                    &recording.act(GameAction::PayUnlessCost { pay: false }),
                    spell
                ));
                assert!(recording.runner.state().objects[&land].tapped);
            }
            Some(_) => assert!(countered(&events, spell)),
            None => assert_eq!(reports(&events, spell), [StackResolutionOutcome::Resolved]),
        }
        recording.check(spell, Zone::Exile, None);
    }

    let (runner, spell) = escaped_bolt(None);
    let mut recording = ExitRecording::new(runner);
    recording.resolve();
    recording.check(spell, Zone::Graveyard, None);
}
