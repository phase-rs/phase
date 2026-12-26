//! CR 611.3a: a continuous static that reads player state (counters, speed, completed dungeons)
//! applies to the new value as soon as an action changes it.

use engine::ai_support::legal_actions;
use engine::game::combat::{can_block_pair, AttackTarget};
use engine::game::dungeon::{is_bottommost, room_count, DungeonId, DungeonProgress};
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{keywords::effective_keyword_instances, layers::evaluate_layers, players};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{FlashbackCost, Keyword, KeywordKind};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::proposed_event::{CounterPlacement, ProposedEvent};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const MYCOSYNTH_FIEND: &str =
    "This creature gets +1/+1 for each poison counter your opponents have.";
const KALEMNE: &str = "Double strike, vigilance\nWhenever you cast a creature spell with mana value 5 or greater, you get an experience counter.\nKalemne gets +1/+1 for each experience counter you have.";
const CLOISTER_GARGOYLE: &str = "When this creature enters, venture into the dungeon. (Enter the first room or advance to the next room.)\nAs long as you've completed a dungeon, this creature gets +3/+0 and has flying.";

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(9_999), false, vec![]); count]
}

/// Casts `spell` (and, when `target` is set, targets that player), then resolves it and every
/// trigger it causes, ending at P0's priority with an empty stack.
fn cast_and_settle(runner: &mut GameRunner, spell: ObjectId, target: Option<PlayerId>) {
    let _ = match target {
        Some(player) => runner.cast(spell).target_player(player).resolve(),
        None => runner.cast(spell).resolve(),
    };
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert!(state.stack.is_empty(), "the stack has resolved");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        state.waiting_for
    );
}

/// Adds Ichor Rats ("When this creature enters, each player gets a poison counter.") to P0's hand
/// with {B}{B}{B} floating.
fn add_ichor_rats(scenario: &mut GameScenario) -> ObjectId {
    let db = shared_card_db().expect("the checked-in fixture holds Ichor Rats");
    let rats = scenario.add_real_card(P0, "Ichor Rats", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Black, 3));
    rats
}

fn poison(runner: &GameRunner) -> Vec<u32> {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.poison_counters)
        .collect()
}

/// CR 122.1f + CR 611.3a: Viridian Betrayers ("This creature has infect as long as an opponent is
/// poisoned.") has infect as soon as Ichor Rats' enter trigger poisons its opponent.
#[test]
fn betrayers_has_infect_once_the_ichor_rats_trigger_resolves() {
    let db = shared_card_db().expect("the checked-in fixture holds Viridian Betrayers");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let betrayers = scenario.add_real_card(P0, "Viridian Betrayers", Zone::Battlefield, db);
    let rats = add_ichor_rats(&mut scenario);
    let mut runner = scenario.build();
    assert!(!runner.state().objects[&betrayers].has_keyword(&Keyword::Infect));

    cast_and_settle(&mut runner, rats, None);

    assert_eq!(runner.state().objects[&rats].zone, Zone::Battlefield);
    assert_eq!(poison(&runner), [1, 1]);
    assert!(runner.state().objects[&betrayers].has_keyword(&Keyword::Infect));
}

/// CR 122.1 + CR 613.4c: Mycosynth Fiend ("This creature gets +1/+1 for each poison counter your
/// opponents have.") is 3/3 once Ichor Rats' trigger gives its opponent a poison counter.
#[test]
fn mycosynth_fiend_grows_once_the_ichor_rats_trigger_resolves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fiend = scenario
        .add_creature_from_oracle(P0, "Mycosynth Fiend", 2, 2, MYCOSYNTH_FIEND)
        .id();
    let rats = add_ichor_rats(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&fiend].power(Reader::Outside),
        Some(2)
    );

    cast_and_settle(&mut runner, rats, None);

    assert_eq!(poison(&runner), [1, 1]);
    let fiend = &runner.state().objects[&fiend];
    assert_eq!(
        (
            fiend.power(Reader::Outside),
            fiend.toughness(Reader::Outside)
        ),
        (Some(3), Some(3))
    );
}

/// CR 122.1 + CR 613.4c: Kalemne, Disciple of Iroas ("Kalemne gets +1/+1 for each experience
/// counter you have.") is 4/4 once its own cast trigger gives P0 an experience counter.
#[test]
fn kalemne_grows_once_its_experience_trigger_resolves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kalemne = scenario
        .add_creature_from_oracle(P0, "Kalemne, Disciple of Iroas", 3, 3, KALEMNE)
        .id();
    // Gigantosaurus: {G}{G}{G}{G}{G}, 10/10, no rules text.
    let gigantosaurus = scenario
        .add_creature_to_hand_from_oracle(P0, "Gigantosaurus", 10, 10, "")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green; 5],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Green, 5));
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&kalemne].power(Reader::Outside),
        Some(3)
    );

    cast_and_settle(&mut runner, gigantosaurus, None);

    assert_eq!(
        runner.state().objects[&gigantosaurus].zone,
        Zone::Battlefield
    );
    assert_eq!(
        runner.state().players[0].player_counter(&PlayerCounterKind::Experience),
        1
    );
    assert_eq!(
        runner.state().objects[&kalemne].power(Reader::Outside),
        Some(4)
    );
}

/// CR 702.179d + CR 702.179e: Gastal Raider ("Max speed — This creature gets +1/+1 and has
/// menace.") gets the bonus once Shock's life loss raises P0's speed from 3 to 4.
#[test]
fn gastal_raider_has_max_speed_once_speed_reaches_four() {
    let db = shared_card_db().expect("the checked-in fixture holds Gastal Raider and Shock");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let raider = scenario.add_real_card(P0, "Gastal Raider", Zone::Battlefield, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
    let mut runner = scenario.build();
    runner.state_mut().players[0].speed = Some(3);
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());
    let before = &runner.state().objects[&raider];
    assert_eq!(
        (
            before.power(Reader::Outside),
            before.has_keyword(&Keyword::Menace)
        ),
        (Some(2), false)
    );

    cast_and_settle(&mut runner, shock, Some(P1));

    assert_eq!(runner.state().players[1].life, 18);
    assert_eq!(runner.state().players[0].speed, Some(4));
    let raider = &runner.state().objects[&raider];
    assert_eq!(
        (
            raider.power(Reader::Outside),
            raider.has_keyword(&Keyword::Menace)
        ),
        (Some(3), true)
    );
}

/// CR 704.5t + CR 309.7: Cloister Gargoyle ("As long as you've completed a dungeon, this creature
/// gets +3/+0 and has flying.") gets the bonus when the state-based action completes the dungeon
/// its controller's venture marker sits at the bottom of.
#[test]
fn cloister_gargoyle_has_its_bonus_once_an_sba_completes_the_dungeon() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gargoyle = scenario
        .add_creature_from_oracle(P0, "Cloister Gargoyle", 0, 4, CLOISTER_GARGOYLE)
        .id();
    let mut runner = scenario.build();
    let dungeon = DungeonId::LostMineOfPhandelver;
    let bottom = (0..room_count(dungeon))
        .find(|room| is_bottommost(dungeon, *room))
        .expect("Lost Mine of Phandelver has a bottommost room");
    runner.state_mut().dungeon_progress.insert(
        P0,
        DungeonProgress {
            current_dungeon: Some(dungeon),
            current_room: bottom,
            completed: Default::default(),
        },
    );
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&gargoyle].power(Reader::Outside),
        Some(0)
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().dungeon_progress[&P0]
        .completed
        .contains(&dungeon));
    let gargoyle = &runner.state().objects[&gargoyle];
    assert_eq!(
        (
            gargoyle.power(Reader::Outside),
            gargoyle.has_keyword(&Keyword::Flying)
        ),
        (Some(3), true)
    );
}

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const HIVE: &str = "At the beginning of your upkeep, you lose 1 life and create a 1/1 colorless Phyrexian Mite artifact creature token with toxic 1 and \"This token can't block.\"\nCorrupted — As long as an opponent has three or more poison counters, creatures you control with toxic have lifelink.";
const DRAKE: &str = "Flying\nInfect (This creature deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)\n{3}{U}: Proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)";

fn add_hive(s: &mut GameScenario) -> ObjectId {
    s.add_enchantment_from_oracle(P0, "Skrelv's Hive", HIVE)
        .from_oracle_text_with_keywords(&["Corrupted"], HIVE)
        .id()
}

fn hive_duelist(s: &mut GameScenario) -> ObjectId {
    s.at_phase(Phase::PreCombatMain);
    add_hive(s);
    s.add_real_card(
        P0,
        "Jawbone Duelist",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    )
}

fn seeded(s: GameScenario, counts: &[u32]) -> GameRunner {
    let mut r = s.build();
    assert_eq!(r.state().players.len(), counts.len());
    for (player, &count) in r.state_mut().players.iter_mut().zip(counts) {
        player.poison_counters = count;
    }
    evaluate_layers(r.state_mut());
    assert_eq!(poison(&r), counts);
    r
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty());
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        r.state().waiting_for
    );
}

fn stats(r: &GameRunner, id: ObjectId) -> (i32, i32) {
    let obj = &r.state().objects[&id];
    assert_eq!(obj.zone, Zone::Battlefield);
    (
        obj.power(Reader::Outside).unwrap(),
        obj.toughness(Reader::Outside).unwrap(),
    )
}

fn lifelink(r: &GameRunner, id: ObjectId) -> bool {
    r.state().objects[&id].has_keyword(&Keyword::Lifelink)
}

fn add_drake(s: &mut GameScenario) -> ObjectId {
    s.with_mana_pool(P0, mana(ManaType::Blue, 4));
    s.add_creature(P0, "Viral Drake", 1, 4)
        .with_subtypes(vec!["Phyrexian", "Drake"])
        .from_oracle_text_with_keywords(&["Flying", "Infect", "Proliferate"], DRAKE)
        .id()
}

// CR 701.34a: the controller may select any number of eligible players, including none.
fn proliferate(
    r: &mut GameRunner,
    drake: ObjectId,
    eligible_player: PlayerId,
    selected: Option<PlayerId>,
) {
    assert_eq!(r.state().players[0].mana_pool.total(), 4);
    r.activate(drake, 0).resolve();
    let WaitingFor::ProliferateChoice { player, eligible } = &r.state().waiting_for else {
        panic!("expected proliferate, got {:?}", r.state().waiting_for);
    };
    assert_eq!(*player, P0);
    assert!(eligible.contains(&TargetRef::Player(eligible_player)));
    r.act(GameAction::SelectTargets {
        targets: selected.into_iter().map(TargetRef::Player).collect(),
    })
    .unwrap();
    settled(r);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
}

/// CR 102.3: a poisoned teammate is not an opponent.
#[test]
fn hive_excludes_teammate_poison() {
    let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    let id = hive_duelist(&mut s);
    let r = seeded(s, &[0, 3, 0, 0]);
    assert_eq!(players::teammates(r.state(), P0), [P1]);
    assert_eq!(players::opponents(r.state(), P0), [P2, P3]);
    assert!(r.state().objects[&id].keywords.contains(&Keyword::Toxic(1)));
    assert!(!lifelink(&r, id));
}

/// CR 810.10a: each opposing head has the team's poison total.
#[test]
fn hive_counts_shared_opposing_poison_after_proliferate() {
    let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    let id = hive_duelist(&mut s);
    let drake = add_drake(&mut s);
    let mut r = seeded(s, &[0, 0, 1, 1]);
    assert_eq!(players::opponents(r.state(), P0), [P2, P3]);
    assert_eq!(players::team_poison_total(r.state(), P2), 2);
    assert!(!lifelink(&r, id));
    proliferate(&mut r, drake, P2, Some(P2));
    assert_eq!(poison(&r), [0, 0, 2, 1]);
    assert_eq!(players::team_poison_total(r.state(), P3), 3);
    assert!(lifelink(&r, id));
}

/// CR 611.3a + CR 701.34a: one opponent must qualify individually, with each selected counter kind incremented.
#[test]
fn hive_reads_selected_opponent_after_proliferate() {
    for selected in [Some(P1), None] {
        let mut s = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
        let id = hive_duelist(&mut s);
        let drake = add_drake(&mut s);
        let mut r = seeded(s, &[0, 2, 2]);
        r.state_mut().players[1].energy = 1;
        assert_eq!(players::opponents(r.state(), P0), [P1, P2]);
        assert!(!lifelink(&r, id));
        proliferate(&mut r, drake, P1, selected);
        let delta = u32::from(selected.is_some());
        assert_eq!(poison(&r), [0, 2 + delta, 2]);
        assert_eq!(r.state().players[1].energy, 1 + delta);
        assert_eq!(lifelink(&r, id), selected.is_some());
    }
}

fn apostle_board() -> (GameScenario, ObjectId) {
    let mut s = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    s.at_phase(Phase::PreCombatMain).with_life(P1, 2);
    let id = s.add_real_card(
        P0,
        "Apostle of Invasion",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    (s, id)
}

fn assert_apostle(r: &GameRunner, id: ObjectId, double: bool) {
    assert_eq!(stats(r, id), (4, 4));
    let obj = &r.state().objects[&id];
    assert_eq!(obj.controller, P0);
    assert!(obj.has_keyword(&Keyword::Flying));
    assert_eq!(obj.has_keyword(&Keyword::DoubleStrike), double);
}

/// CR 104.5 + CR 611.3a: only surviving opponents can sustain the grant.
#[test]
fn apostle_rechecks_remaining_opponents_after_shock() {
    for remaining in [3, 2] {
        let (mut s, id) = apostle_board();
        let shock = s.add_real_card(P0, "Shock", Zone::Hand, shared_card_db().unwrap());
        s.with_mana_pool(P0, mana(ManaType::Red, 1));
        let mut r = seeded(s, &[0, 3, remaining]);
        assert_apostle(&r, id, true);
        cast_and_settle(&mut r, shock, Some(P1));
        assert!(r.state().players[1].is_eliminated);
        assert_eq!(players::opponents(r.state(), P0), [P2]);
        assert_apostle(&r, id, remaining >= 3);
    }
}

fn attack_unblocked(r: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    r.advance_to_combat();
    r.declare_attackers(attacks).unwrap();
    for _ in 0..32 {
        if r.between_combat_damage_steps()
            || matches!(r.state().waiting_for, WaitingFor::ReplacementChoice { .. })
        {
            return;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[]).unwrap();
            }
            ref other => panic!("unexpected combat prompt: {other:?}"),
        }
    }
    panic!("combat never reached damage");
}

fn finish_combat(r: &mut GameRunner) {
    r.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(r.state().phase, Phase::PostCombatMain);
    settled(r);
}

fn damage_to(r: &GameRunner, source: ObjectId, target: PlayerId) -> Vec<u32> {
    r.state()
        .damage_dealt_this_turn
        .iter()
        .filter(|d| d.source_id == source && d.is_combat && d.target == TargetRef::Player(target))
        .map(|d| d.amount)
        .collect()
}

/// CR 104.5 + CR 510.4: losing double strike after first damage prevents a second assignment.
#[test]
fn apostle_loses_double_strike_between_damage_steps() {
    let (mut s, id) = apostle_board();
    s.with_life(P1, 1);
    let duelist = s.add_real_card(
        P0,
        "Jawbone Duelist",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut r = seeded(s, &[0, 3, 2]);
    assert_apostle(&r, id, true);
    attack_unblocked(
        &mut r,
        &[
            (id, AttackTarget::Player(P2)),
            (duelist, AttackTarget::Player(P1)),
        ],
    );
    assert!(r.between_combat_damage_steps());
    assert!(r.state().players[1].is_eliminated);
    assert_eq!(damage_to(&r, id, P2), [4]);
    assert_eq!(r.life(P2), 16);
    assert_apostle(&r, id, false);
    r.pass_combat_damage_window();
    finish_combat(&mut r);
    assert_eq!(damage_to(&r, id, P2), [4]);
    assert_eq!(r.life(P2), 16);
}

/// CR 510.4 + CR 120.3f + CR 120.3g: only the second hit benefits from the first hit's toxic result.
#[test]
fn hive_grants_lifelink_between_damage_steps() {
    let mut s = GameScenario::new();
    let id = hive_duelist(&mut s);
    let mut r = seeded(s, &[0, 2]);
    assert!(!lifelink(&r, id));
    attack_unblocked(&mut r, &[(id, AttackTarget::Player(P1))]);
    assert!(r.between_combat_damage_steps());
    assert_eq!(damage_to(&r, id, P1), [1]);
    assert_eq!((r.life(P0), r.life(P1), poison(&r)), (20, 19, vec![0, 3]));
    assert!(lifelink(&r, id));
    r.pass_combat_damage_window();
    finish_combat(&mut r);
    assert_eq!(damage_to(&r, id, P1), [1, 1]);
    assert_eq!((r.life(P0), r.life(P1), poison(&r)), (21, 18, vec![0, 4]));
}

fn only_token(r: &GameRunner, subtype: &str, toxic: u32) -> ObjectId {
    let tokens: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| r.state().objects[id].is_token)
        .collect();
    assert_eq!(tokens.len(), 1);
    let obj = &r.state().objects[&tokens[0]];
    assert_eq!(obj.controller, P0);
    assert!(obj.card_types.core_types.contains(&CoreType::Creature));
    for ty in ["Phyrexian", subtype] {
        assert!(obj.card_types.subtypes.iter().any(|s| s == ty));
    }
    assert!(obj.keywords.contains(&Keyword::Toxic(toxic)));
    tokens[0]
}

fn remove_opposing_counters(r: &mut GameRunner, spell: ObjectId) {
    r.cast(spell)
        .modes(&[4])
        .resolve()
        .assert_zone(&[spell], Zone::Graveyard);
    settled(r);
    assert_eq!(poison(r)[1], 0);
}

/// CR 503.1a + CR 109.5 + CR 611.3a: the upkeep creates a separate token. The live grant
/// reaches the controller's toxic creatures of any magnitude only while an opponent qualifies.
#[test]
fn hive_upkeep_and_filtered_grant_follow_addition_and_removal() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::Untap)
        .with_library_top(P0, &["Forest", "Swamp"]);
    let hive = add_hive(&mut s);
    let priest = s.add_real_card(P0, "Necrogen Rotpriest", Zone::Battlefield, db);
    let bear = s.add_real_card(P0, "Runeclaw Bear", Zone::Battlefield, db);
    let opposing = s.add_real_card(P1, "Jawbone Duelist", Zone::Battlefield, db);
    let rats = s.add_real_card(P0, "Ichor Rats", Zone::Hand, db);
    let act = s.add_real_card(P0, "Final Act", Zone::Hand, db);
    let mut r = seeded(s, &[3, 2]);
    r.advance_to_upkeep();
    assert_eq!(r.state().stack.len(), 1);
    let trigger = &r.state().stack[0];
    assert_eq!((trigger.source_id, trigger.controller), (hive, P0));
    assert_eq!(r.life(P0), 20);
    r.advance_until_stack_empty();
    settled(&r);
    assert_eq!(r.life(P0), 19);
    let mite = only_token(&r, "Mite", 1);
    assert_eq!(stats(&r, mite), (1, 1));
    let token = &r.state().objects[&mite];
    assert!(token.card_types.core_types.contains(&CoreType::Artifact));
    assert!(token.effective_colors().is_empty());
    // CR 509.1b: the Mite's restriction rules out an otherwise legal block.
    assert!(can_block_pair(r.state(), bear, opposing));
    assert!(!can_block_pair(r.state(), mite, opposing));
    assert!(r.state().objects[&priest]
        .keywords
        .contains(&Keyword::Toxic(2)));
    assert!(r.state().objects[&opposing]
        .keywords
        .contains(&Keyword::Toxic(1)));
    assert!(!lifelink(&r, mite));
    assert!(!lifelink(&r, priest));
    // Upkeep has already begun. Pass its priority window without replaying step entry.
    r.pass_both_players();
    assert_eq!(r.state().phase, Phase::Draw);
    r.pass_both_players();
    assert_eq!(r.state().phase, Phase::PreCombatMain);
    settled(&r);
    assert_eq!(r.life(P0), 19);
    for unit in mana(ManaType::Black, 9) {
        let _ = r.state_mut().add_mana_to_pool(P0, unit);
    }
    cast_and_settle(&mut r, rats, None);
    assert_eq!(poison(&r), [4, 3]);
    assert!(lifelink(&r, mite));
    assert!(lifelink(&r, priest));
    assert!(!lifelink(&r, bear));
    assert!(!lifelink(&r, opposing));
    remove_opposing_counters(&mut r, act);
    assert_eq!(poison(&r), [4, 0]);
    assert_eq!(only_token(&r, "Mite", 1), mite);
    assert_eq!(stats(&r, priest), (1, 5));
    assert!(!lifelink(&r, mite));
    assert!(!lifelink(&r, priest));
}

/// CR 303.4e + CR 109.5 + CR 613.4c: the Aura's controller supplies the opponent
/// scope. Both bonuses follow the attachment, but only one requires poison.
#[test]
fn conviction_keeps_its_unconditional_bonus_on_an_opposing_creature() {
    const TEXT: &str = "Flash\nEnchant creature\nEnchanted creature gets +1/+1.\nCorrupted — As long as an opponent has three or more poison counters, enchanted creature gets an additional +1/+0 and has first strike.";
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bear = s.add_real_card(P1, "Runeclaw Bear", Zone::Battlefield, db);
    let aura = s
        .add_enchantment_to_hand_from_oracle(P0, "Zealot's Conviction", TEXT)
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Flash", "Enchant", "Corrupted"], TEXT)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::White],
        })
        .id();
    let rats = add_ichor_rats(&mut s);
    let act = s.add_real_card(P0, "Final Act", Zone::Hand, db);
    s.with_mana_pool(P0, mana(ManaType::White, 1))
        .with_mana_pool(P0, mana(ManaType::Black, 6));
    let mut r = seeded(s, &[0, 2]);
    let check = |r: &GameRunner, count| {
        settled(r);
        let a = &r.state().objects[&aura];
        assert_eq!(
            (a.zone, a.controller, a.attached_to),
            (Zone::Battlefield, P0, Some(AttachTarget::Object(bear)))
        );
        let b = &r.state().objects[&bear];
        assert_eq!(b.controller, P1);
        assert!(poison(r)[0] < 3);
        assert_eq!(poison(r)[1], count);
        assert_eq!(stats(r, bear), if count == 3 { (4, 3) } else { (3, 3) });
        assert_eq!(b.has_keyword(&Keyword::FirstStrike), count == 3);
    };
    r.cast(aura).target_object(bear).resolve();
    check(&r, 2);
    cast_and_settle(&mut r, rats, None);
    check(&r, 3);
    remove_opposing_counters(&mut r, act);
    check(&r, 0);
}

fn prologue_board(blue: usize) -> (GameScenario, [ObjectId; 2]) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    s.at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Forest", "Swamp", "Island", "Plains"])
        .with_mana_pool(P0, mana(ManaType::Blue, blue));
    let spells =
        std::array::from_fn(|_| s.add_real_card(P0, "Prologue to Phyresis", Zone::Hand, db));
    (s, spells)
}

/// CR 810.10 + CR 810.10a: each opponent gets a counter, and both read the shared total.
fn cast_prologue(r: &mut GameRunner, spell: ObjectId, per_head: u32) {
    let outcome = r.cast(spell).resolve();
    outcome.assert_hand_drawn(P0, 1);
    outcome.assert_zone(&[spell], Zone::Graveyard);
    settled(r);
    assert_eq!(poison(r), [0, 0, per_head, per_head]);
    assert_eq!(players::team_poison_total(r.state(), P2), 2 * per_head);
}

/// CR 702.34a: the graveyard grant supplies the printed cost and exiles the resolved spell.
#[test]
fn viral_spawning_gains_castable_flashback_in_the_graveyard() {
    let (mut s, [first, second]) = prologue_board(4);
    let spell = s.add_real_card(
        P0,
        "Viral Spawning",
        Zone::Graveyard,
        shared_card_db().unwrap(),
    );
    let mut r = s.build();
    let flashback =
        |r: &GameRunner| effective_keyword_instances(r.state(), spell, KeywordKind::Flashback);
    cast_prologue(&mut r, first, 1);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert!(flashback(&r).is_empty());
    cast_prologue(&mut r, second, 2);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    let keyword = Keyword::Flashback(FlashbackCost::Mana(ManaCost::Cost {
        generic: 2,
        shards: vec![ManaCostShard::Green],
    }));
    assert_eq!(flashback(&r).as_slice(), std::slice::from_ref(&keyword));
    for unit in mana(ManaType::Colorless, 2)
        .into_iter()
        .chain(mana(ManaType::Green, 1))
    {
        let _ = r.state_mut().add_mana_to_pool(P0, unit);
    }
    assert_eq!(r.state().players[0].mana_pool.total(), 3);
    r.cast(spell)
        .casting_variant(CastingVariant::Flashback)
        .casting_keyword(keyword)
        .resolve()
        .assert_zone(&[spell], Zone::Exile);
    settled(&r);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    let beast = only_token(&r, "Beast", 1);
    assert_eq!(stats(&r, beast), (3, 3));
    assert_eq!(
        r.state().objects[&beast].effective_colors(),
        [ManaColor::Green]
    );
}

/// CR 601.2f: the reduction removes two generic mana only when the opponent qualifies.
#[test]
fn distorted_curiosity_charges_the_live_reduced_cost() {
    const TEXT: &str = "Corrupted — This spell costs {2} less to cast if an opponent has three or more poison counters.\nDraw two cards.";
    for (casts, available, expected_offer) in [(1, 1, false), (1, 3, true), (2, 1, true)] {
        let (mut s, [first, second]) = prologue_board(2 * casts + available);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, "Distorted Curiosity", false, TEXT)
            .from_oracle_text_with_keywords(&["Corrupted"], TEXT)
            .with_mana_cost(ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::Blue],
            })
            .id();
        let mut r = s.build();
        cast_prologue(&mut r, first, 1);
        if casts == 2 {
            cast_prologue(&mut r, second, 2);
        }
        assert_eq!(r.state().players[0].mana_pool.total(), available);
        let offered = legal_actions(r.state())
            .iter()
            .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == spell));
        assert_eq!(
            offered, expected_offer,
            "{casts} Prologue(s), {available} blue mana"
        );
        if offered {
            let outcome = r.cast(spell).resolve();
            outcome.assert_hand_drawn(P0, 2);
            outcome.assert_zone(&[spell], Zone::Graveyard);
            assert_eq!(r.state().players[0].mana_pool.total(), 0);
        } else {
            assert_eq!(r.state().objects[&spell].zone, Zone::Hand);
            assert_eq!(r.state().players[0].mana_pool.total(), 1);
        }
        settled(&r);
    }
}

/// CR 611.3a + CR 613.4c: the Steed counts itself, and both conditions must hold.
#[test]
fn incisor_steed_requires_both_artifacts_and_poison() {
    const TEXT: &str = "Vigilance\nCorrupted Metalcraft — As long as you control three or more artifacts and an opponent has three or more poison counters, Incisor Steed gets +3/+0.";
    for artifacts in [2, 3] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let steed = s
            .add_creature(P0, "Incisor Steed", 1, 4)
            .as_artifact_creature()
            .with_subtypes(vec!["Phyrexian", "Horse"])
            .from_oracle_text_with_keywords(&["Corrupted Metalcraft", "Vigilance"], TEXT)
            .id();
        for _ in 1..artifacts {
            s.add_real_card(
                P0,
                "Ornithopter",
                Zone::Battlefield,
                shared_card_db().unwrap(),
            );
        }
        let rats = add_ichor_rats(&mut s);
        let mut r = seeded(s, &[0, 2]);
        assert_eq!(stats(&r, steed), (1, 4));
        cast_and_settle(&mut r, rats, None);
        assert_eq!(poison(&r), [1, 3]);
        assert_eq!(
            stats(&r, steed),
            if artifacts == 3 { (4, 4) } else { (1, 4) }
        );
    }
}

/// CR 120.4c + CR 616.1 + CR 611.3a: only the settled poison result enables lifelink.
#[test]
fn hive_waits_for_ordered_toxic_replacements() {
    const TEXT: &str = "Haste\nToxic 3 (Players dealt combat damage by this creature also get three poison counters.)";
    for double_first in [true, false] {
        let db = shared_card_db().unwrap();
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        add_hive(&mut s);
        let attacker = s
            .add_creature(P0, "Tyrranax Atrocity", 4, 4)
            .with_subtypes(vec!["Phyrexian", "Dinosaur"])
            .from_oracle_text_with_keywords(&["Haste", "Toxic"], TEXT)
            .id();
        let doubler = s.add_real_card(P0, "Vorinclex, Monstrous Raider", Zone::Battlefield, db);
        let halver = s.add_real_card(P1, "Vorinclex, Monstrous Raider", Zone::Battlefield, db);
        assert_ne!(doubler, halver);
        let mut r = seeded(s, &[0, 0]);
        let check = |r: &GameRunner| {
            assert_eq!(stats(r, attacker), (4, 4));
            assert!(r.state().objects[&attacker]
                .keywords
                .contains(&Keyword::Toxic(3)));
        };
        check(&r);
        assert_eq!((r.life(P0), r.life(P1)), (20, 20));
        assert!(!lifelink(&r, attacker));
        attack_unblocked(&mut r, &[(attacker, AttackTarget::Player(P1))]);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P1,
                candidate_count: 2,
                ..
            }
        ));
        let pending = r.state().pending_replacement.as_ref().unwrap();
        assert!(matches!(
            pending.proposed,
            ProposedEvent::AddCounter {
                count: 3,
                placement: CounterPlacement::Player {
                    actor: P0,
                    player_id: P1,
                    counter_kind: PlayerCounterKind::Poison,
                    ..
                },
                ..
            }
        ));
        assert_eq!(pending.candidates.len(), 2);
        for source in [doubler, halver] {
            assert!(pending.candidates.iter().any(|c| c.source == source));
        }
        check(&r);
        // CR 120.4c + CR 120.4d: the poison placement is still a proposal, so
        // no poison has settled and the threshold hasn't been met.
        assert_eq!(poison(&r), [0, 0]);
        assert!(!lifelink(&r, attacker));
        let desired = if double_first { doubler } else { halver };
        let index = pending
            .candidates
            .iter()
            .position(|c| c.source == desired)
            .unwrap();
        r.act(GameAction::ChooseReplacement { index }).unwrap();
        finish_combat(&mut r);
        assert!(r.state().pending_replacement.is_none());
        check(&r);
        assert_eq!(damage_to(&r, attacker, P1), [4]);
        assert_eq!((r.life(P0), r.life(P1)), (20, 16));
        assert_eq!(poison(&r), [0, if double_first { 3 } else { 2 }]);
        assert_eq!(lifelink(&r, attacker), double_first);
    }
}
