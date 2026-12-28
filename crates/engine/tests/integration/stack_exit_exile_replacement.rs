use engine::database::card_db::CardDatabase;
use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::engine_resolve_batch::resolve_all_ready_prefix;
use engine::game::object_reads::Reader;
use engine::game::rehydrate_game_from_card_db;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, ResolveAllConsentDecision, ResolveAllScope};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    AutoPassMode, CastingVariant, GameState, PersistedGameState, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::replay::{
    ReplayHeader, ReplayLog, REPLAY_FORMAT_VERSION, STACK_EXIT_EXILE_FORMAT_VERSION,
    TARGET_LIFE_CHECK_FORMAT_VERSION,
};
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::statics::CastFrequency;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const DAUTHI: &str = "Dauthi Voidwalker";
const KESS: &str = "Kess, Dissident Mage";
const HINDER: &str = "Counter target spell. If that spell is countered this way, put that card on your choice of the top or bottom of its owner's library instead of into that player's graveyard.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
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
    let mut events = act(runner, GameAction::PassPriority);
    events.extend(act(runner, GameAction::PassPriority));
    events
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

fn add_hinder(scenario: &mut GameScenario) -> ObjectId {
    let mut builder = scenario.add_spell_to_hand_from_oracle(P1, "Hinder", true, HINDER);
    builder.with_mana_cost(db().get_face_by_name("Hinder").unwrap().mana_cost.clone());
    builder.id()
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

fn hindered_spell(variant: CastingVariant) -> (GameRunner, ObjectId) {
    let mut scenario = board();
    let hinder = add_hinder(&mut scenario);
    let card = match variant {
        CastingVariant::Flashback => "Think Twice",
        CastingVariant::Aftermath => "Commit",
        CastingVariant::GraveyardPermission { .. } => "Lightning Bolt",
        other => panic!("unexpected test casting variant {other:?}"),
    };
    let spell = scenario.add_real_card(P0, card, Zone::Graveyard, db());
    let variant = if matches!(variant, CastingVariant::GraveyardPermission { .. }) {
        kess_variant(scenario.add_real_card(P0, KESS, Zone::Battlefield, db()))
    } else {
        variant
    };
    let mut runner = start(scenario);
    let cast = runner.cast(spell).casting_variant(variant);
    match variant {
        CastingVariant::Flashback => cast.commit(),
        CastingVariant::Aftermath => cast.modal_back_face(true).commit(),
        CastingVariant::GraveyardPermission { .. } => cast.target_player(P1).commit(),
        other => panic!("unexpected test casting variant {other:?}"),
    };
    cast_response(&mut runner, hinder, spell);
    (runner, spell)
}

#[test]
fn hindered_flashback_and_aftermath_spells_are_exiled() {
    for variant in [
        CastingVariant::Flashback,
        CastingVariant::Aftermath,
        kess_variant(ObjectId(0)),
    ] {
        let (mut runner, spell) = hindered_spell(variant);
        assert!(countered(&resolve(&mut runner), spell));
        assert_eq!(zone(&runner, spell), Zone::Exile, "{variant:?}");
        assert_settled(&runner);
    }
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

fn kess_bolt(
    counter: Option<&str>,
    redirect: Option<&str>,
    permission: Option<CastingVariant>,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Lightning Bolt", Zone::Graveyard, db());
    let kess = scenario.add_real_card(P0, KESS, Zone::Battlefield, db());
    let grant = permission.map(|_| scenario.add_real_card(P0, "Past in Flames", Zone::Hand, db()));
    let counter = counter.map(|name| scenario.add_real_card(P1, name, Zone::Hand, db()));
    let redirect = redirect.map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db()));
    let mut runner = start(scenario);
    if let Some(grant) = grant {
        runner.cast(grant).commit();
        runner.resolve_top();
    }
    let variant = match permission {
        Some(CastingVariant::Flashback) => CastingVariant::Flashback,
        _ => kess_variant(kess),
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
        let (mut runner, spell, _) = kess_bolt(Some(counter), None, None);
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
fn rest_in_peace_adds_no_prompt() {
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
    let mut swift = scenario.add_spell_to_hand_from_oracle(
        P1,
        "Swift Silence",
        true,
        "Counter all other spells. Draw a card for each spell countered this way.",
    );
    swift.with_mana_cost(
        db().get_face_by_name("Swift Silence")
            .unwrap()
            .mana_cost
            .clone(),
    );
    let swift = swift.id();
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
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .commit();
        cast_response(&mut runner, counter, spell);
        assert!(countered(&resolve(&mut runner), spell));
        assert_eq!(zone(&runner, spell), Zone::Exile);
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
fn kess_rider_competes_with_dauthi() {
    let (mut runner, spell, dauthi) = kess_bolt(None, Some(DAUTHI), None);
    runner.resolve_top();
    assert_eq!(runner.life(P1), 17);
    both_dauthi_choices(runner, spell, dauthi.unwrap());
}

#[test]
fn the_selected_permission_decides_the_rule() {
    for (permission, end) in [
        (CastingVariant::Normal, Zone::Library),
        (CastingVariant::Flashback, Zone::Exile),
    ] {
        let (mut runner, spell, _) = kess_bolt(Some("Memory Lapse"), None, Some(permission));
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
    let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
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
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::effect(spell, Zone::Hand, spell),
        &mut vec![]
    ));
    runner.cast(spell).commit();
    assert_ne!(runner.state().objects[&spell].incarnation, old_incarnation);
    cast_response(&mut runner, counters[1], spell);
    runner.resolve_top();
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    assert_settled(&runner);
}

#[test]
fn a_copy_of_a_flashback_spell_does_not_prompt() {
    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db());
    let valgavoth = scenario.add_real_card(P1, "Valgavoth, Terror Eater", Zone::Battlefield, db());
    let mut runner = start(scenario);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    runner.cast(twincast).target_object(spell).commit();
    let copy = resolve(&mut runner)
        .iter()
        .find_map(|event| match event {
            GameEvent::SpellCopied {
                object_id,
                original_id,
                ..
            } if *original_id == spell => Some(*object_id),
            _ => None,
        })
        .expect("Twincast copied Think Twice");
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.id),
        Some(copy)
    );
    let drawn = runner.state().library_of(P0)[0];
    runner.resolve_top();
    assert_eq!(zone(&runner, drawn), Zone::Hand);
    assert!(!runner.state().objects.contains_key(&copy));
    assert!(runner.state().stack.iter().all(|entry| entry.id != copy));
    assert!(!runner.state().exile.contains(&copy));
    assert!(!runner.state().players[0].graveyard.contains(&copy));
    runner.resolve_top();
    choose(&mut runner, spell, valgavoth, spell);
    assert_settled(&runner);
}

fn restore_choice(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let saved: PersistedGameState = serde_json::from_slice(&json).unwrap();
    let restored = saved
        .into_game_state()
        .expect("parked replacement survives a save");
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
            player_count: 2,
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
        let mut events = self.act(GameAction::PassPriority);
        events.extend(self.act(GameAction::PassPriority));
        events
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
        for version in [TARGET_LIFE_CHECK_FORMAT_VERSION, REPLAY_FORMAT_VERSION] {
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

    let (runner, spell, _) = kess_bolt(Some("Memory Lapse"), None, None);
    let mut recording = ExitRecording::new(runner);
    assert!(countered(&recording.resolve(), spell));
    assert_eq!(recording.runner.state().library_of(P0)[0], spell);
    recording.check(spell, Zone::Library, Some(1));
}

#[test]
fn older_recordings_are_refused_when_hinder_counters_a_spell() {
    for variant in [CastingVariant::Flashback, kess_variant(ObjectId(0))] {
        let (runner, spell) = hindered_spell(variant);
        let mut recording = ExitRecording::new(runner);
        assert!(countered(&recording.resolve(), spell));
        recording.check(spell, Zone::Exile, Some(1));
    }

    let mut scenario = board();
    let spell = scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db());
    let hinder = add_hinder(&mut scenario);
    let twincast = scenario.add_real_card(P1, "Twincast", Zone::Hand, db());
    let mut runner = start(scenario);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .commit();
    cast_response(&mut runner, hinder, spell);
    runner.cast(twincast).target_object(hinder).commit();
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
        .expect("copy of Hinder")
        .id;
    assert_ne!(copy, hinder);
    let events = recording.resolve();
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::SpellCountered { object_id, countered_by, .. }
            if *object_id == spell && *countered_by == copy
    )));
    assert!(!recording.runner.state().objects.contains_key(&copy));
    recording.resolve();
    recording.check(spell, Zone::Exile, Some(4));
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
                assert!(matches!(
                    recording.runner.state().waiting_for,
                    WaitingFor::UnlessPayment { player: P0, .. }
                ));
                assert!(countered(
                    &recording.act(GameAction::PayUnlessCost { pay: false }),
                    spell
                ));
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
