//! Issue #6917: a resolving effect that changes characteristics and states no
//! duration lasts until the end of the game (CR 611.2a). It must survive the
//! cleanup step, where only "until end of turn" and "this turn" effects end
//! (CR 514.2).
//!
//! Every card is built from its verbatim Oracle text. Each duration test asserts
//! the effect is live before it crosses a turn boundary.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const OKO_THIEF: &str = "[+2]: Create a Food token. (It's an artifact with \"{2}, {T}, Sacrifice this token: You gain 3 life.\")\n[+1]: Target artifact or creature loses all abilities and becomes a green Elk creature with base power and toughness 3/3.\n[\u{2212}5]: Exchange control of target artifact or creature you control and target creature an opponent controls with power 3 or less.";
const OKO_LORWYN: &str = "At the beginning of your first main phase, you may pay {G}. If you do, transform Oko.\n[+2]: Up to one target creature gains all creature types. (This effect doesn't end.)\n[+1]: Target creature gets -2/-0 until your next turn.";
const LIZARD: &str = "Trample\nLizard Formula \u{2014} When Lizard, Connors's Curse enters, up to one other target creature loses all abilities and becomes a green Lizard creature with base power and toughness 4/4.";
const TURN_TO_FROG: &str = "Until end of turn, target creature loses all abilities and becomes a blue Frog with base power and toughness 1/1.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const ABIGALE: &str = "Flying, first strike, lifelink\nWhen Abigale enters, up to one other target creature loses all abilities. Put a flying counter, a first strike counter, and a lifelink counter on that creature.";
const ADMIRAL_BRASS: &str = "When Admiral Brass enters, mill four cards.\nAt the beginning of combat on your turn, you may return target Pirate creature card from your graveyard to the battlefield with a finality counter on it. It has base power and toughness 4/4. It gains haste until end of turn. (If a creature with a finality counter on it would die, exile it instead.)";
const HELLCAT: &str = "Haste\nWhen Hellcat dies, return her to the battlefield under her owner's control with a +1/+1 counter on her. She loses all abilities and gains haste.";
const MURDER: &str = "Destroy target creature.";
const COMBADGE: &str = "When you cast this spell, copy it. (The copy becomes a token.)\nEquipped creature has \"Whenever this creature attacks while you control another creature with a Communicator attached to it, this creature can't be blocked this turn.\"\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)";
const GIGANTOPLASM: &str = "You may have this creature enter as a copy of any creature on the battlefield, except it has \"{X}: This creature has base power and toughness X/X.\"";

const OKO_PLUS_ONE: usize = 1;
const OKO_LORWYN_PLUS_TWO: usize = 0;

/// Give each player cards to draw, so that turn walks do not end the game.
fn stock_libraries(scenario: &mut GameScenario, players: &[PlayerId]) {
    for &player in players {
        for _ in 0..6 {
            scenario.add_card_to_library_top(player, "Filler");
        }
    }
}

/// `RemoveAllSubtypes` and `AddAllCreatureTypes` read the game's creature-type
/// list, which a bare scenario leaves empty.
fn set_creature_types(runner: &mut GameRunner, types: &[&str]) {
    runner.state_mut().all_creature_types = types.iter().map(|t| t.to_string()).collect();
}

/// Advance past this turn's cleanup step (CR 514.2) into the next turn.
fn cross_turn_boundary(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..400 {
        if runner.state().turn_number > start {
            break;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        if runner.act(action).is_err() {
            break;
        }
    }
    assert!(
        runner.state().turn_number > start,
        "turn boundary was not crossed: still turn {start}, phase {:?}, waiting {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let obj = &runner.state().objects[&id];
    (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
}

fn subtypes(runner: &GameRunner, id: ObjectId) -> Vec<String> {
    runner.state().objects[&id].card_types.subtypes.clone()
}

fn has_keyword(runner: &GameRunner, id: ObjectId, keyword: Keyword) -> bool {
    runner.state().objects[&id].has_keyword(&keyword)
}

fn assert_elk(runner: &GameRunner, id: ObjectId, when: &str) {
    let obj = &runner.state().objects[&id];
    assert_eq!(obj.zone, Zone::Battlefield, "{when}: zone");
    assert_eq!(power_toughness(runner, id), (Some(3), Some(3)), "{when}");
    assert_eq!(obj.color, vec![ManaColor::Green], "{when}: color");
    assert_eq!(
        obj.card_types.core_types,
        vec![CoreType::Creature],
        "{when}: card types"
    );
    assert_eq!(subtypes(runner, id), ["Elk"], "{when}: creature types");
    assert!(obj.keywords.is_empty(), "{when}: {:?}", obj.keywords);
    assert!(obj.abilities.is_empty(), "{when}: {:?}", obj.abilities);
}

/// The printed 2/2 flying Bear every test below targets or leaves alone.
fn assert_printed_bear(runner: &GameRunner, id: ObjectId, when: &str) {
    assert_eq!(power_toughness(runner, id), (Some(2), Some(2)), "{when}");
    assert_eq!(subtypes(runner, id), ["Bear"], "{when}");
    assert!(has_keyword(runner, id, Keyword::Flying), "{when}: flying");
}

fn add_bear(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .flying()
        .id()
}

fn add_oko(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "Oko, Thief of Crowns", "Oko", 4, OKO_THIEF)
        .id()
}

/// CR 611.2a: Oko's +1 states no duration, on a creature and on a noncreature
/// artifact alike.
#[test]
fn oko_elk_persists_on_a_creature_and_on_an_artifact() {
    for target_is_artifact in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        stock_libraries(&mut scenario, &[P0, P1]);
        let oko = add_oko(&mut scenario);
        let target = if target_is_artifact {
            scenario
                .add_artifact_from_oracle(P1, "Sol Ring", "{T}: Add {C}{C}.")
                .id()
        } else {
            add_bear(&mut scenario, P1)
        };
        let bystander = add_bear(&mut scenario, P1);
        let mut runner = scenario.build();
        set_creature_types(&mut runner, &["Bear", "Elk"]);

        runner
            .activate(oko, OKO_PLUS_ONE)
            .target_object(target)
            .resolve();
        assert_elk(&runner, target, "before cleanup");
        assert_printed_bear(&runner, bystander, "before cleanup");

        cross_turn_boundary(&mut runner);
        cross_turn_boundary(&mut runner);

        assert_elk(&runner, target, "after two turns");
        assert_printed_bear(&runner, bystander, "after two turns");
    }
}

/// CR 205.1a + CR 205.3g: an artifact that becomes only a creature loses its Communicator artifact type.
#[test]
fn oko_elk_drops_the_communicator_artifact_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let oko = add_oko(&mut scenario);
    let combadge = scenario
        .add_artifact_from_oracle(P1, "Combadge", COMBADGE)
        .with_subtypes(vec!["Communicator", "Equipment"])
        .id();
    let mut runner = scenario.build();
    set_creature_types(&mut runner, &["Bear", "Elk"]);

    runner
        .activate(oko, OKO_PLUS_ONE)
        .target_object(combadge)
        .resolve();
    assert_elk(&runner, combadge, "after Oko's +1");
}

/// CR 611.2a: Lizard's enters trigger states no duration.
#[test]
fn lizard_enters_change_persists() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let lizard = scenario
        .add_creature_to_hand_from_oracle(P0, "Lizard, Connors's Curse", 5, 5, LIZARD)
        .with_mana_cost(ManaCost::zero())
        .id();
    let target = add_bear(&mut scenario, P1);
    let mut runner = scenario.build();
    set_creature_types(&mut runner, &["Bear", "Lizard"]);

    runner.cast(lizard).target_object(target).resolve();

    let assert_lizard_form = |runner: &GameRunner, when: &str| {
        let obj = &runner.state().objects[&target];
        assert_eq!(
            power_toughness(runner, target),
            (Some(4), Some(4)),
            "{when}"
        );
        assert_eq!(obj.color, vec![ManaColor::Green], "{when}");
        assert_eq!(subtypes(runner, target), ["Lizard"], "{when}");
        assert!(obj.keywords.is_empty(), "{when}: {:?}", obj.keywords);
        assert!(has_keyword(runner, lizard, Keyword::Trample), "{when}");
    };
    assert_lizard_form(&runner, "before cleanup");

    cross_turn_boundary(&mut runner);
    cross_turn_boundary(&mut runner);

    assert_lizard_form(&runner, "after two turns");
}

/// "Up to one" with no other creature: nothing changes.
#[test]
fn lizard_with_no_other_creature_keeps_itself_unchanged() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let lizard = scenario
        .add_creature_to_hand_from_oracle(P0, "Lizard, Connors's Curse", 5, 5, LIZARD)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(lizard).resolve();
    cross_turn_boundary(&mut runner);

    assert_eq!(runner.state().objects[&lizard].zone, Zone::Battlefield);
    assert_eq!(power_toughness(&runner, lizard), (Some(5), Some(5)));
    assert!(has_keyword(&runner, lizard, Keyword::Trample));
}

/// CR 611.2a + CR 514.2: Turn to Frog's stated duration still ends at cleanup,
/// and the undurated Elk effect underneath it remains.
#[test]
fn stated_duration_over_the_elk_still_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let oko = add_oko(&mut scenario);
    let elk = add_bear(&mut scenario, P1);
    let control = add_bear(&mut scenario, P1);
    let [frog_elk, frog_control] = [(); 2].map(|()| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Turn to Frog", true, TURN_TO_FROG)
            .id()
    });
    let mut runner = scenario.build();
    set_creature_types(&mut runner, &["Bear", "Elk", "Frog"]);

    runner
        .activate(oko, OKO_PLUS_ONE)
        .target_object(elk)
        .resolve();
    runner.cast(frog_elk).target_object(elk).resolve();
    runner.cast(frog_control).target_object(control).resolve();

    for frog in [elk, control] {
        assert_eq!(power_toughness(&runner, frog), (Some(1), Some(1)));
        assert_eq!(runner.state().objects[&frog].color, vec![ManaColor::Blue]);
        assert_eq!(subtypes(&runner, frog), ["Frog"]);
    }

    cross_turn_boundary(&mut runner);

    assert_elk(&runner, elk, "after the Frog effect ended");
    assert_printed_bear(&runner, control, "after the Frog effect ended");
}

/// CR 800.4a: the departure of the effect's controller does not end it.
#[test]
fn elk_persists_after_okos_controller_leaves_the_game() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1, p2]);
    let oko = add_oko(&mut scenario);
    let elk = add_bear(&mut scenario, P1);
    let mut runner = scenario.build();
    set_creature_types(&mut runner, &["Bear", "Elk"]);

    runner
        .activate(oko, OKO_PLUS_ONE)
        .target_object(elk)
        .resolve();
    cross_turn_boundary(&mut runner);
    assert_elk(&runner, elk, "on a later turn");

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("concession is accepted");

    assert!(runner.state().players[0].is_eliminated);
    assert!(!runner.state().battlefield.contains(&oko));
    assert_elk(&runner, elk, "after Oko's controller left");
}

/// CR 400.7: a blinked Elk returns as a new object with its printed values.
#[test]
fn blinked_elk_returns_with_printed_values() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let oko = add_oko(&mut scenario);
    let elk = add_bear(&mut scenario, P0);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let mut runner = scenario.build();
    set_creature_types(&mut runner, &["Bear", "Elk"]);

    runner
        .activate(oko, OKO_PLUS_ONE)
        .target_object(elk)
        .resolve();
    cross_turn_boundary(&mut runner);
    cross_turn_boundary(&mut runner);
    assert_elk(&runner, elk, "before the blink");

    runner.cast(cloudshift).target_object(elk).resolve();

    assert_eq!(runner.state().objects[&elk].zone, Zone::Battlefield);
    assert_printed_bear(&runner, elk, "after the blink");
}

/// CR 611.2a: "loses all abilities" on its own, with keyword counters placed by
/// the same trigger.
#[test]
fn abigale_ability_removal_persists() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let abigale = scenario
        .add_creature_to_hand_from_oracle(P0, "Abigale, Eloquent First-Year", 1, 1, ABIGALE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let target = scenario.add_creature(P1, "Target", 2, 2).trample().id();
    let bystander = scenario.add_creature(P1, "Bystander", 2, 2).trample().id();
    let mut runner = scenario.build();

    runner.cast(abigale).target_object(target).resolve();
    assert!(!has_keyword(&runner, target, Keyword::Trample));

    cross_turn_boundary(&mut runner);

    assert!(!has_keyword(&runner, target, Keyword::Trample));
    assert!(has_keyword(&runner, bystander, Keyword::Trample));
    let counters = runner.state().objects[&target].counters(Reader::Outside);
    for kind in [
        KeywordKind::Flying,
        KeywordKind::FirstStrike,
        KeywordKind::Lifelink,
    ] {
        assert_eq!(
            counters.get(&CounterType::Keyword(kind)),
            Some(&1),
            "{kind:?}"
        );
    }
    for keyword in [Keyword::Flying, Keyword::FirstStrike, Keyword::Lifelink] {
        assert!(has_keyword(&runner, target, keyword.clone()), "{keyword:?}");
    }
}

/// CR 611.2a: each sentence keeps its own duration. The base power and toughness
/// persist; the haste "until end of turn" does not (CR 514.2).
#[test]
fn admiral_brass_base_pt_persists_while_haste_ends() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    scenario.add_creature_from_oracle(P0, "Admiral Brass, Unsinkable", 3, 3, ADMIRAL_BRASS);
    let pirate = scenario
        .add_creature_to_graveyard(P0, "Pirate", 1, 1)
        .with_subtypes(vec!["Pirate"])
        .id();
    let mut runner = scenario.build();

    for _ in 0..40 {
        let action = match runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(pirate)),
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. }
                if runner.state().battlefield.contains(&pirate)
                    && runner.state().stack.is_empty() =>
            {
                break
            }
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("drive the combat trigger");
    }
    assert!(runner.state().battlefield.contains(&pirate));
    assert_eq!(power_toughness(&runner, pirate), (Some(4), Some(4)));
    assert!(has_keyword(&runner, pirate, Keyword::Haste));

    cross_turn_boundary(&mut runner);

    assert_eq!(power_toughness(&runner, pirate), (Some(4), Some(4)));
    assert!(!has_keyword(&runner, pirate, Keyword::Haste));
}

/// CR 611.2a: "gains all creature types. (This effect doesn't end.)"
#[test]
fn oko_lorwyn_creature_types_persist() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let oko = scenario
        .add_planeswalker_from_oracle(P0, "Oko, Lorwyn Liege", "Oko", 3, OKO_LORWYN)
        .id();
    let target = add_bear(&mut scenario, P1);
    let mut runner = scenario.build();
    set_creature_types(&mut runner, &["Bear", "Elk"]);
    assert!(!subtypes(&runner, target).iter().any(|i| i == "Elk"));

    runner
        .activate(oko, OKO_LORWYN_PLUS_TWO)
        .target_object(target)
        .resolve();
    assert!(subtypes(&runner, target).iter().any(|i| i == "Elk"));

    cross_turn_boundary(&mut runner);

    assert!(subtypes(&runner, target).iter().any(|i| i == "Elk"));
}

/// CR 611.2a + CR 603.10a: the returned Hellcat stays without her dies trigger
/// after the turn ends, so a second death is final.
#[test]
fn hellcat_stays_without_abilities_after_returning() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let hellcat = scenario
        .add_creature_from_oracle(P0, "Hellcat, Undying Vigilante", 2, 2, HELLCAT)
        .id();
    let [first_murder, second_murder] = [(); 2].map(|()| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id()
    });
    let mut runner = scenario.build();

    runner.cast(first_murder).target_object(hellcat).resolve();
    let returned = &runner.state().objects[&hellcat];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(
        returned
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );

    cross_turn_boundary(&mut runner);
    cross_turn_boundary(&mut runner);
    // Sanity only: haste is also printed.
    assert!(has_keyword(&runner, hellcat, Keyword::Haste));

    runner.cast(second_murder).target_object(hellcat).resolve();

    assert_eq!(runner.state().objects[&hellcat].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
}

/// CR 611.2a + CR 611.2d: a dynamic base power and toughness persists, and its
/// value stays the one determined on resolution. Gigantoplasm's copied ability
/// sets base power and toughness X/X with no stated duration.
#[test]
fn gigantoplasm_dynamic_base_pt_persists_and_stays_fixed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1]);
    let bear = add_bear(&mut scenario, P1);
    let plasm = scenario
        .add_creature_to_hand_from_oracle(P0, "Gigantoplasm", 0, 0, GIGANTOPLASM)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.with_mana_pool(
        P0,
        (0..5)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    runner
        .cast(plasm)
        .replacement_choice(0)
        .copy_target(bear)
        .resolve();
    assert_printed_bear(&runner, plasm, "copied");
    assert_eq!(runner.state().objects[&plasm].abilities.len(), 1);

    runner.activate(plasm, 0).x(5).resolve();
    assert_eq!(runner.state().objects[&plasm].zone, Zone::Battlefield);
    assert_eq!(power_toughness(&runner, plasm), (Some(5), Some(5)));

    cross_turn_boundary(&mut runner);
    assert_eq!(runner.state().objects[&plasm].zone, Zone::Battlefield);
    assert_eq!(power_toughness(&runner, plasm), (Some(5), Some(5)));
    assert_printed_bear(&runner, bear, "bystander");
}
