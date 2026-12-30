use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{DamageRecord, GameState, PlayerDamageHistoryEntry, WaitingFor};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const GOLLUM: &str = "Gollum, Obsessed Stalker";
const GOLLUM_ORACLE: &str = "Skulk (This creature can't be blocked by creatures with greater power.)\nAt the beginning of your end step, each opponent dealt combat damage this game by a creature named Gollum, Obsessed Stalker loses life equal to the amount of life you gained this turn.";
const BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SALVE: &str = "Choose one —\n• Target player gains 3 life.\n• Prevent the next 3 damage that would be dealt to any target this turn.";
const BEARS: &str = "Grizzly Bears";

fn gollum(board: &mut GameScenario, player: PlayerId) -> ObjectId {
    board
        .add_creature(player, GOLLUM, 1, 1)
        .as_legendary()
        .with_subtypes(vec!["Halfling", "Horror"])
        .from_oracle_text_with_keywords(&["Skulk"], GOLLUM_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}"))
        .id()
}

fn spell(
    board: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
    instant: bool,
    text: &str,
) -> ObjectId {
    board
        .add_spell_to_hand_from_oracle(player, name, instant, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn nectar(board: &mut GameScenario) -> ObjectId {
    spell(
        board,
        P0,
        "Sacred Nectar",
        "{1}{W}",
        false,
        "You gain 4 life.",
    )
}

fn prepare_board(mut board: GameScenario, players: &[PlayerId]) -> GameScenario {
    board.at_phase(Phase::PreCombatMain);
    for &player in players {
        board.with_library_top(player, &["Plains"; 6]);
    }
    board
}

fn ffa(players: &[PlayerId]) -> GameScenario {
    prepare_board(
        GameScenario::new_n_player(players.len() as u8, 331),
        players,
    )
}

fn lands(board: &mut GameScenario, player: PlayerId, color: ManaColor, count: usize) {
    for _ in 0..count {
        board.add_basic_land(player, color);
    }
}

fn pass_or_declare_empty(runner: &mut GameRunner) {
    match runner.state().waiting_for {
        WaitingFor::Priority { .. } => {
            runner.pass_holding_team().expect("pass priority");
        }
        WaitingFor::DeclareAttackers { .. } => {
            runner.declare_attackers(&[]).expect("skip attacks");
        }
        WaitingFor::DeclareBlockers { .. } => {
            runner.declare_blockers(&[]).expect("skip blocks");
        }
        // CR 805.6a: the active Two-Headed Giant team draws in the order it likes.
        WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
            let player = candidates[0];
            runner
                .act(GameAction::ChooseDrawStepPlayer { player })
                .expect("order the team draw step");
        }
        ref prompt => panic!("unexpected prompt: {prompt:?}"),
    }
}

fn arrive(runner: &mut GameRunner, phase: Phase) {
    for _ in 0..40 {
        if runner.state().phase == phase {
            return;
        }
        pass_or_declare_empty(runner);
    }
    panic!("did not reach {phase:?}");
}

fn next_main(runner: &mut GameRunner, active: PlayerId) {
    let previous = runner.state().turn_number;
    for _ in 0..180 {
        let state = runner.state();
        if state.turn_number > previous
            && state.active_player == active
            && state.phase == Phase::PreCombatMain
        {
            return;
        }
        pass_or_declare_empty(runner);
    }
    panic!("did not reach next main phase for {active:?}");
}

fn attack(runner: &mut GameRunner, attackers: &[(ObjectId, PlayerId)]) {
    arrive(runner, Phase::DeclareAttackers);
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&(source, player)| (source, AttackTarget::Player(player)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("declare attackers");
    arrive(runner, Phase::PostCombatMain);
}

fn resolve_end_step_trigger(runner: &mut GameRunner, source: ObjectId) {
    arrive(runner, Phase::End);
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == source),
        "the expected end-step trigger reached the stack"
    );
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
}

fn hit(row: &DamageRecord, source: ObjectId, player: PlayerId, combat: bool) -> bool {
    row.source_id == source && row.target == TargetRef::Player(player) && row.is_combat == combat
}

fn lifetime_hit(row: &PlayerDamageHistoryEntry, source: ObjectId, player: PlayerId) -> bool {
    row.source_id == source && row.recipient == player && row.is_combat()
}

fn turn_hit(state: &GameState, source: ObjectId, player: PlayerId, combat: bool) -> bool {
    state
        .damage_dealt_this_turn
        .iter()
        .any(|row| hit(row, source, player, combat))
}

#[test]
fn generated_gollum_names_the_creature_and_rewards_an_earlier_hit() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::{
        lifetime_damage_source_name, DamageKindFilter, HistoryWindow, PlayerFilter,
    };

    let db = CardDatabase::from_integration_fixture_cached().expect("generated card fixture");
    let mut board = ffa(&[P0, P1]);
    let stalker = board.add_real_card(P0, GOLLUM, Zone::Battlefield, &db);
    let gain = board.add_real_card(P0, "Sacred Nectar", Zone::Hand, &db);
    lands(&mut board, P0, ManaColor::White, 2);
    let mut runner = board.build();

    // SHAPE: the decoded end-step scope must retain the literal Named property.
    let scope = runner.state().objects[&stalker]
        .base_trigger_definitions
        .iter()
        .find(|trigger| trigger.phase == Some(Phase::End))
        .and_then(|trigger| trigger.execute.as_ref())
        .and_then(|ability| ability.player_scope.as_ref());
    let Some(PlayerFilter::OpponentDealtDamage {
        window: HistoryWindow::ThisGame,
        kind: DamageKindFilter::CombatOnly,
        source,
        min_sources,
        ..
    }) = scope
    else {
        panic!("expected lifetime combat scope, got {scope:?}");
    };
    assert_eq!(
        lifetime_damage_source_name(source.as_deref(), *min_sources),
        Some(GOLLUM)
    );

    // CR 120.2a + CR 120.3a: establish the qualifying combat hit before cleanup.
    attack(&mut runner, &[(stalker, P1)]);
    assert!(turn_hit(runner.state(), stalker, P1, true));
    assert_eq!(runner.life(P1), 19);
    next_main(&mut runner, P0);
    assert!(runner.state().damage_dealt_this_turn.is_empty());

    // CR 608.2i + CR 119.3: the earlier hit makes P1 lose this turn's gain.
    runner.cast(gain).resolve().assert_life_delta(P0, 4);
    let before = runner.life(P1);
    resolve_end_step_trigger(&mut runner, stalker);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.life(P1), before - 4);
}

#[test]
fn r1_lifetime_hit_survives_cleanup_and_r5_only_current_gain_counts() {
    let mut board = ffa(&[P0, P1, P2]);
    let stalker = gollum(&mut board, P0);
    lands(&mut board, P0, ManaColor::White, 2);
    lands(&mut board, P0, ManaColor::Red, 2);
    let gain = nectar(&mut board);
    let bolt = spell(&mut board, P0, "Lightning Bolt", "{R}", true, BOLT);
    let mut runner = board.build();

    attack(&mut runner, &[(stalker, P1)]);
    assert!(turn_hit(runner.state(), stalker, P1, true));
    assert_eq!(runner.life(P1), 19);
    next_main(&mut runner, P0);
    assert!(runner.state().damage_dealt_this_turn.is_empty());

    let before_gain = runner.life(P0);
    runner.cast(gain).resolve();
    assert_eq!(runner.life(P0), before_gain + 4);
    runner.cast(bolt).target_player(P0).resolve();
    assert_eq!(runner.life(P0), before_gain + 1);
    let untouched = runner.life(P2);
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(
        runner.life(P1),
        15,
        "the earlier victim loses the gross gain"
    );
    assert_eq!(runner.life(P2), untouched);
    assert_eq!(runner.life(P0), before_gain + 1);

    next_main(&mut runner, P0);
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(
        runner.life(P1),
        15,
        "a previous turn's life gain does not count"
    );
}

#[test]
fn r2_other_controller_and_damage_time_name_qualify() {
    let mut board = ffa(&[P0, P1, P2, P3]);
    let stalker = gollum(&mut board, P0);
    let other = gollum(&mut board, P1);
    let bears = board.add_creature_from_oracle(P1, BEARS, 2, 2, "").id();
    let gain = nectar(&mut board);
    lands(&mut board, P0, ManaColor::White, 2);
    lands(&mut board, P0, ManaColor::Blue, 8);
    let bounce = spell(
        &mut board,
        P0,
        "Unsummon",
        "{U}",
        true,
        "Return target creature to its owner's hand.",
    );
    let copy = spell(
        &mut board,
        P0,
        "True Polymorph",
        "{4}{U}{U}",
        true,
        "Target artifact or creature becomes a copy of another target artifact or creature.",
    );
    let mut runner = board.build();
    next_main(&mut runner, P1);
    attack(&mut runner, &[(other, P2), (bears, P3)]);
    assert!(turn_hit(runner.state(), other, P2, true));
    assert!(turn_hit(runner.state(), bears, P3, true));
    next_main(&mut runner, P0);
    runner.cast(gain).resolve();
    runner.cast(bounce).target_object(other).resolve();
    assert_eq!(runner.state().objects[&other].zone, Zone::Hand);
    runner
        .cast(copy)
        .target_objects(&[bears, stalker])
        .resolve();
    assert_eq!(runner.state().objects[&bears].name, GOLLUM);

    let (qualifies, unchanged) = (runner.life(P2), runner.life(P3));
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(runner.life(P2), qualifies - 4);
    assert_eq!(runner.life(P3), unchanged);
}

#[test]
fn r3_noncombat_and_r4_wrong_name_do_not_qualify() {
    let mut board = ffa(&[P0, P1, P2, P3]);
    let stalker = gollum(&mut board, P0);
    let bears = board.add_creature_from_oracle(P0, BEARS, 2, 2, "").id();
    lands(&mut board, P0, ManaColor::White, 2);
    lands(&mut board, P0, ManaColor::Red, 6);
    let gain = nectar(&mut board);
    let ignition = spell(
        &mut board, P0, "Chandra's Ignition", "{3}{R}{R}", false,
        "Target creature you control deals damage equal to its power to each other creature and each opponent.",
    );
    let mut runner = board.build();
    attack(&mut runner, &[(stalker, P1), (bears, P3)]);
    runner.cast(gain).resolve();
    runner.cast(ignition).target_object(stalker).resolve();
    assert!(turn_hit(runner.state(), stalker, P1, true));
    assert!(turn_hit(runner.state(), stalker, P2, false));
    assert!(turn_hit(runner.state(), bears, P3, true));

    let lives = [P1, P2, P3].map(|player| runner.life(player));
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(
        [P1, P2, P3].map(|player| runner.life(player)),
        [lives[0] - 4, lives[1], lives[2]]
    );
}

#[test]
fn p5_prevented_hit_does_not_enter_either_ledger() {
    let mut board = ffa(&[P0, P1, P2]);
    let stalker = gollum(&mut board, P0);
    lands(&mut board, P0, ManaColor::White, 3);
    let gain = nectar(&mut board);
    let fog = spell(
        &mut board,
        P0,
        "Holy Day",
        "{W}",
        true,
        "Prevent all combat damage that would be dealt this turn.",
    );
    let mut runner = board.build();
    attack(&mut runner, &[(stalker, P1)]);
    next_main(&mut runner, P0);

    runner.cast(fog).resolve();
    let untouched = runner.life(P2);
    attack(&mut runner, &[(stalker, P2)]);
    assert_eq!(runner.life(P2), untouched);
    assert!(!turn_hit(runner.state(), stalker, P2, true));
    assert!(!runner
        .state()
        .player_damage_history
        .iter()
        .any(|row| lifetime_hit(row, stalker, P2)));
    assert!(runner
        .state()
        .player_damage_history
        .iter()
        .any(|row| lifetime_hit(row, stalker, P1)));

    runner.cast(gain).resolve();
    let qualifies = runner.life(P1);
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(runner.life(P1), qualifies - 4);
    assert_eq!(runner.life(P2), untouched);
}

#[test]
fn t1_two_headed_giant_teammate_is_not_an_opponent() {
    let mut board = prepare_board(
        GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 331),
        &[P0, P1, P2, P3],
    );
    let stalker = gollum(&mut board, P0);
    lands(&mut board, P0, ManaColor::White, 2);
    lands(&mut board, P2, ManaColor::Red, 3);
    let gain = nectar(&mut board);
    let treason = spell(
        &mut board, P2, "Act of Treason", "{2}{R}", false,
        "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)",
    );

    let mut runner = board.build();
    attack(&mut runner, &[(stalker, P2)]);
    assert!(turn_hit(runner.state(), stalker, P2, true));
    next_main(&mut runner, P2);
    runner.cast(treason).target_object(stalker).resolve();
    assert_eq!(runner.state().objects[&stalker].controller, P2);
    attack(&mut runner, &[(stalker, P1)]);
    assert!(turn_hit(runner.state(), stalker, P1, true));
    next_main(&mut runner, P0);
    assert_eq!(runner.state().objects[&stalker].controller, P0);
    assert!(runner.state().damage_dealt_this_turn.is_empty());

    runner.cast(gain).resolve();
    let own_life = team_life_total(runner.state(), P0);
    let opponent_life = team_life_total(runner.state(), P2);
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(team_life_total(runner.state(), P2), opponent_life - 4);
    assert_eq!(team_life_total(runner.state(), P0), own_life);
}

#[test]
fn l1_repeat_hit_with_different_amount_keeps_the_first_record() {
    let mut board = ffa(&[P0, P1, P2]);
    let stalker = gollum(&mut board, P0);
    let other = gollum(&mut board, P2);
    lands(&mut board, P0, ManaColor::Green, 1);
    lands(&mut board, P0, ManaColor::White, 3);
    let gain = nectar(&mut board);
    let grow = |board: &mut GameScenario| {
        spell(
            board,
            P0,
            "Giant Growth",
            "{G}",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
    };
    let growth1 = grow(&mut board);
    let growth2 = grow(&mut board);
    let salve = spell(&mut board, P0, "Healing Salve", "{W}", true, SALVE);
    let mut runner = board.build();

    runner.cast(growth1).target_object(stalker).resolve();
    attack(&mut runner, &[(stalker, P1)]);
    assert_eq!(runner.state().damage_dealt_this_turn[0].amount, 4);

    next_main(&mut runner, P2);
    attack(&mut runner, &[(other, P1)]);
    assert_eq!(runner.state().player_damage_history.len(), 2);
    let history = runner.state().player_damage_history.clone();
    let facts = runner.state().player_damage_history_digest();
    next_main(&mut runner, P0);
    runner.cast(growth2).target_object(stalker).resolve();
    runner.cast(salve).modes(&[1]).target_player(P1).resolve();
    attack(&mut runner, &[(stalker, P1)]);
    let repeat = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .find(|row| hit(row, stalker, P1, true))
        .expect("partially prevented hit delivered");
    assert_eq!(repeat.amount, 1);
    assert_eq!(runner.state().player_damage_history.len(), 2);
    assert_eq!(runner.state().player_damage_history, history);
    assert_eq!(runner.state().player_damage_history_digest(), facts);
    runner.cast(gain).resolve();
    let before = runner.life(P1);
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(runner.life(P1), before - 4);
}

fn row(state: &GameState, source: ObjectId) -> &PlayerDamageHistoryEntry {
    state
        .player_damage_history
        .iter()
        .find(|row| lifetime_hit(row, source, P1))
        .expect("combat hit recorded")
}

fn assert_wire_omits_damage_journals(wire: &serde_json::Value) {
    assert!(wire.get("objects").is_some());
    for journal in ["player_damage_history", "damage_dealt_this_turn"] {
        assert!(wire.get(journal).is_none(), "the wire omits {journal}");
    }
}

#[test]
fn equal_damage_sources_redact_independently_on_the_wire() {
    use engine::types::card_type::CoreType;

    let mut board = ffa(&[P0, P1]);
    let hidden = board.add_creature_from_oracle(P0, BEARS, 2, 2, "").id();
    let public = board.add_creature_from_oracle(P0, BEARS, 2, 2, "").id();
    lands(&mut board, P0, ManaColor::Blue, 1);
    let bounce = spell(
        &mut board,
        P0,
        "Unsummon",
        "{U}",
        true,
        "Return target creature to its owner's hand.",
    );
    let mut runner = board.build();
    attack(&mut runner, &[(hidden, P1), (public, P1)]);
    runner
        .cast(bounce)
        .target_object(hidden)
        .resolve()
        .assert_zone(&[hidden], Zone::Hand);
    let state = runner.state();
    let before = state.player_damage_history.clone();
    assert_eq!(before.len(), 2);
    let view = filter_state_for_viewer(state, P1);
    assert_wire_omits_damage_journals(&serde_json::to_value(&view).unwrap());
    assert_eq!(view.player_damage_history.len(), 2);
    let anonymous = row(&view, ObjectId(0));
    assert_eq!(anonymous.source_name, HIDDEN_CARD_NAME);
    assert!(anonymous.source_core_types.is_empty());
    assert_eq!(anonymous.source_incarnation, None);
    assert_eq!(row(&view, public), row(state, public));
    assert_eq!(row(&view, public).source_name, BEARS);
    assert_eq!(row(&view, public).source_core_types, [CoreType::Creature]);
    assert_eq!(state.player_damage_history, before);
    assert_eq!(row(state, hidden).source_name, BEARS);
}

#[test]
fn v1_bounced_source_identity_is_redacted_after_cleanup() {
    use engine::types::actions::AlternativeCastDecision;
    use engine::types::card_type::CoreType;
    use engine::types::game_state::CastingVariant;

    let mut board = ffa(&[P0, P1]);
    let stalker = gollum(&mut board, P0);
    let bears = board.add_creature_from_oracle(P0, BEARS, 2, 2, "").id();
    let willbender = board
        .add_creature_to_hand(P0, "Willbender", 1, 2)
        .from_oracle_text_with_keywords(
            &["Morph"],
            "Morph {1}{U} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)\nWhen this creature is turned face up, change the target of target spell or ability with a single target.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .id();
    lands(&mut board, P0, ManaColor::Blue, 3);
    let mut bounce = || {
        spell(
            &mut board,
            P0,
            "Unsummon",
            "{U}",
            true,
            "Return target creature to its owner's hand.",
        )
    };
    let (bounce_stalker, bounce_morph) = (bounce(), bounce());
    let mut runner = board.build();
    runner
        .cast(willbender)
        .casting_variant(CastingVariant::FaceDown)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    assert!(runner.state().objects[&willbender].face_down);
    next_main(&mut runner, P0);
    attack(&mut runner, &[(stalker, P1), (bears, P1), (willbender, P1)]);
    next_main(&mut runner, P0);
    runner.cast(bounce_stalker).target_object(stalker).resolve();
    runner
        .cast(bounce_morph)
        .target_object(willbender)
        .resolve();

    let state = runner.state();
    assert!(state.damage_dealt_this_turn.is_empty());
    let view = filter_state_for_viewer(state, P1);
    for source in [stalker, willbender] {
        assert_eq!(state.objects[&source].zone, Zone::Hand);
        assert_eq!(row(state, source).source_core_types, [CoreType::Creature]);
    }
    assert_eq!(view.player_damage_history.len(), 3);
    for entry in view
        .player_damage_history
        .iter()
        .filter(|entry| entry.source_id != bears)
    {
        assert!(lifetime_hit(entry, ObjectId(0), P1));
        assert_eq!(entry.source_incarnation, None);
        assert!(entry.source_core_types.is_empty());
        assert_eq!(entry.source_name, HIDDEN_CARD_NAME);
    }
    assert_eq!(row(state, stalker).source_name, GOLLUM);
    assert_eq!(row(&view, bears), row(state, bears));
}

#[test]
fn r6_turn_window_counts_current_hits_and_clears_on_the_next_turn() {
    let mut board = ffa(&[P0, P1]);
    let fury = board
        .add_creature(P0, "Furious Spinesplitter", 3, 3)
        .from_oracle_text_with_keywords(
            &["Trample"],
            "Trample\nAt the beginning of your end step, put a +1/+1 counter on this creature for each opponent who was dealt damage this turn.",
        )
        .id();
    lands(&mut board, P0, ManaColor::Red, 1);
    let bolt = spell(&mut board, P0, "Lightning Bolt", "{R}", true, BOLT);
    let mut runner = board.build();
    let counters = |runner: &GameRunner| {
        runner.state().objects[&fury]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
    };
    runner.cast(bolt).target_player(P1).resolve();
    assert!(turn_hit(runner.state(), bolt, P1, false));
    resolve_end_step_trigger(&mut runner, fury);
    assert_eq!(counters(&runner), Some(1));
    next_main(&mut runner, P0);
    assert!(runner.state().damage_dealt_this_turn.is_empty());
    assert!(!runner.state().player_damage_history.is_empty());
    resolve_end_step_trigger(&mut runner, fury);
    assert_eq!(counters(&runner), Some(1));
}

#[test]
fn manifested_damage_source_is_private_on_the_wire_after_cleanup() {
    check_manifest_choice(true);
}

#[test]
fn manifested_damage_source_is_private_on_the_wire_same_turn() {
    check_manifest_choice(false);
}

fn check_manifest_choice(after_cleanup: bool) {
    let mut board = ffa(&[P0, P1]);
    let stalker = gollum(&mut board, P0);
    let scroll = board.add_artifact_from_oracle(P0, "Scroll of Fate",
            "{T}: Manifest a card from your hand. (Put that card onto the battlefield face down as a 2/2 creature. Turn it face up any time for its mana cost if it's a creature card.)").id();
    let bounce = spell(
        &mut board,
        P0,
        "Unsummon",
        "{U}",
        true,
        "Return target creature to its owner's hand.",
    );
    let gain = nectar(&mut board);
    lands(&mut board, P0, ManaColor::Blue, 1);
    lands(&mut board, P0, ManaColor::Black, 2);
    lands(&mut board, P0, ManaColor::White, 2);
    let mut runner = board.build();
    attack(&mut runner, &[(stalker, P1)]);
    assert!(turn_hit(runner.state(), stalker, P1, true));
    if after_cleanup {
        next_main(&mut runner, P0);
        assert!(runner.state().damage_dealt_this_turn.is_empty());
    }
    runner
        .cast(bounce)
        .target_object(stalker)
        .resolve()
        .assert_zone(&[stalker], Zone::Hand);
    runner.activate(scroll, 0).resolve();
    assert!(matches!(&runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { player: P0, cards, .. }
            if cards.contains(&stalker) && cards.contains(&gain)));
    let [(mut runner, manifested), (_, in_hand)] =
        [(stalker, gain), (gain, stalker)].map(|(chosen, other)| {
            let mut branch = GameRunner::from_state(runner.state().clone());
            branch
                .act(GameAction::SelectCards {
                    cards: vec![chosen],
                })
                .unwrap();
            let state = branch.state();
            assert!(
                state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
            );
            assert_eq!(state.objects[&other].zone, Zone::Hand);
            assert_eq!(state.objects[&chosen].zone, Zone::Battlefield);
            assert!(state.objects[&chosen].face_down);

            let view = filter_state_for_viewer(state, P1);
            let bytes = serde_json::to_string(&view).unwrap();
            assert_wire_omits_damage_journals(&serde_json::from_str(&bytes).unwrap());
            assert!(view.objects[&chosen].face_down);
            assert_eq!(view.objects[&other].zone, Zone::Hand);
            assert!(!bytes.contains(GOLLUM));
            let owner = filter_state_for_viewer(state, P0);
            assert_eq!(row(state, stalker).source_name, GOLLUM);
            assert_eq!(owner.player_damage_history, state.player_damage_history);
            assert_eq!(owner.damage_dealt_this_turn, state.damage_dealt_this_turn);
            assert_eq!(
                state.damage_dealt_this_turn.len(),
                usize::from(!after_cleanup)
            );
            if !after_cleanup {
                let trusted = &state.damage_dealt_this_turn[0];
                assert!(hit(trusted, stalker, P1, true));
                assert_eq!(trusted.source_name, GOLLUM);
            }
            (branch, view)
        });

    // CR 701.40a + CR 708.5: neither the manifest nor the remaining hand
    // card can be identified by joining the observed hit to a current object.
    assert_eq!(
        manifested.player_damage_history,
        in_hand.player_damage_history
    );
    assert_eq!(
        manifested.damage_dealt_this_turn,
        in_hand.damage_dealt_this_turn
    );
    for view in [&manifested, &in_hand] {
        assert_eq!(view.player_damage_history.len(), 1);
        let entry = &view.player_damage_history[0];
        assert!(entry.is_combat() && entry.recipient == P1);
        assert_eq!(
            view.damage_dealt_this_turn.len(),
            usize::from(!after_cleanup)
        );
        for record in &view.damage_dealt_this_turn {
            assert!(record.is_combat && record.target == TargetRef::Player(P1));
            assert!(
                !view.objects.contains_key(&record.source_id),
                "turn journal identifies {:?}",
                record.source_id
            );
            assert_eq!(record.source_incarnation, None);
            assert_eq!(record.source_name, HIDDEN_CARD_NAME);
            assert!(record.source_core_types.is_empty());
        }
        assert!(
            !view.objects.contains_key(&entry.source_id),
            "lifetime history identifies {:?}",
            entry.source_id
        );
        assert_eq!(entry.source_incarnation, None);
        assert_eq!(entry.source_name, HIDDEN_CARD_NAME);
        assert!(entry.source_core_types.is_empty());
    }

    // CR 701.40b: turn the manifested creature face up for its mana cost.
    runner
        .act(GameAction::TurnFaceUp {
            object_id: stalker,
            x: Some(0),
        })
        .unwrap();
    assert_eq!(runner.state().objects[&stalker].name, GOLLUM);
    runner.cast(gain).resolve();
    assert_eq!(runner.life(P0), 24);
    resolve_end_step_trigger(&mut runner, stalker);
    assert_eq!(runner.life(P1), 15);
}
