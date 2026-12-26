//! Issue #6907: "Move a counter from A onto B" names no kind, so the ability's
//! controller chooses one as it resolves (CR 608.2d), among the kinds that can
//! be moved (CR 122.5). Nesting Grounds, Leech Bonder, Agent's Toolkit, Tidus,
//! Yuna's Guardian and Rikku, Resourceful Guardian.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const NESTING_GROUNDS: &str = "{T}: Add {C}.\n{1}, {T}: Move a counter from target permanent you control onto a second target permanent. Activate only as a sorcery.";
const LEECH_BONDER: &str = "This creature enters with two -1/-1 counters on it.\n{U}, {Q}: Move a counter from target creature onto a second target creature. ({Q} is the untap symbol.)";
const AGENTS_TOOLKIT: &str = "This artifact enters with a +1/+1 counter, a flying counter, a deathtouch counter, and a shield counter on it. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)\nWhenever a creature you control enters, you may move a counter from this artifact onto that creature.\n{2}, Sacrifice this artifact: Draw a card.";

const P2: PlayerId = PlayerId(2);
const PLUS: CounterType = CounterType::Plus1Plus1;
const MINUS: CounterType = CounterType::Minus1Minus1;
const LORE: CounterType = CounterType::Lore;
const STUN: CounterType = CounterType::Stun;
const MOVE_PLUS: &str = "move a +1/+1 counter";
const MOVE_LORE: &str = "move a lore counter";

fn count(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

fn creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    counters: &[(CounterType, u32)],
) -> ObjectId {
    let id = scenario.add_creature(player, name, 4, 4).id();
    for (kind, amount) in counters {
        scenario.with_counter(id, kind.clone(), *amount);
    }
    id
}

fn nesting_grounds(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless]));
    scenario
        .add_land_from_oracle(P0, "Nesting Grounds", NESTING_GROUNDS)
        .id()
}

fn leech_bonder(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(P0, pool(&[ManaType::Blue]));
    scenario
        .add_creature(P0, "Leech Bonder", 3, 3)
        .from_oracle_text(LEECH_BONDER)
        .id()
}

/// CR 107.6: the untap symbol can be paid only by a tapped permanent.
fn tap(runner: &mut GameRunner, id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("the permanent exists")
        .tapped = true;
}

fn activate(runner: &mut GameRunner, source: ObjectId, index: usize, targets: [ObjectId; 2]) {
    let _ = runner
        .activate(source, index)
        .target_objects(&targets)
        .resolve();
}

/// The kind prompt's options, after checking who is asked.
fn kind_options(runner: &GameRunner, chooser: PlayerId) -> Vec<String> {
    match &runner.state().waiting_for {
        WaitingFor::ChooseOneOfBranch {
            player,
            branch_descriptions,
            ..
        } => {
            assert_eq!(*player, chooser, "the ability's controller chooses");
            branch_descriptions.clone()
        }
        other => panic!("expected the counter-kind prompt, got {other:?}"),
    }
}

/// Answer the kind prompt by description and finish resolving.
fn choose(runner: &mut GameRunner, description: &str) {
    let WaitingFor::ChooseOneOfBranch {
        branch_descriptions,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the counter-kind prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let index = branch_descriptions
        .iter()
        .position(|option| option == description)
        .unwrap_or_else(|| panic!("{description} is not among {branch_descriptions:?}"));
    runner
        .act(GameAction::ChooseBranch { index })
        .expect("choose the counter kind");
    runner.advance_until_stack_empty();
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack is empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "play returned to priority, got {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn nesting_grounds_controller_chooses_which_kind_moves() {
    for (description, chosen, other) in [(MOVE_PLUS, PLUS, LORE), (MOVE_LORE, LORE, PLUS)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let grounds = nesting_grounds(&mut scenario);
        let from = creature(&mut scenario, P0, "Donor", &[(PLUS, 2), (LORE, 2)]);
        let onto = creature(&mut scenario, P0, "Recipient", &[]);
        let mut runner = scenario.build();

        activate(&mut runner, grounds, 1, [from, onto]);

        let mut options = kind_options(&runner, P0);
        options.sort();
        assert_eq!(options, [MOVE_PLUS, MOVE_LORE]);
        for kind in [PLUS, LORE] {
            assert_eq!(count(&runner, from, &kind), 2, "nothing moved yet");
            assert_eq!(count(&runner, onto, &kind), 0, "nothing moved yet");
        }

        choose(&mut runner, description);

        assert_settled(&runner);
        assert_eq!(count(&runner, from, &chosen), 1);
        assert_eq!(count(&runner, onto, &chosen), 1);
        assert_eq!(count(&runner, from, &other), 2);
        assert_eq!(count(&runner, onto, &other), 0);
    }
}

#[test]
fn nesting_grounds_with_one_kind_does_not_ask() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let grounds = nesting_grounds(&mut scenario);
    let from = creature(&mut scenario, P0, "Donor", &[(PLUS, 3)]);
    let onto = creature(&mut scenario, P0, "Recipient", &[]);
    let mut runner = scenario.build();

    activate(&mut runner, grounds, 1, [from, onto]);

    assert_settled(&runner);
    assert_eq!(count(&runner, from, &PLUS), 2);
    assert_eq!(count(&runner, onto, &PLUS), 1);
}

#[test]
fn nesting_grounds_with_no_counters_resolves_and_moves_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let grounds = nesting_grounds(&mut scenario);
    let from = creature(&mut scenario, P0, "Donor", &[]);
    let onto = creature(&mut scenario, P0, "Recipient", &[]);
    let mut runner = scenario.build();

    let outcome = runner
        .activate(grounds, 1)
        .target_objects(&[from, onto])
        .resolve();

    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved { kind: EffectKind::MoveCounters, source_id, .. }
                if *source_id == grounds
        )),
        "reach guard: the move ability resolved"
    );
    assert_settled(&runner);
    for id in [from, onto] {
        assert!(runner.state().objects[&id]
            .counters(Reader::Outside)
            .values()
            .all(|&amount| amount == 0));
    }
}

/// CR 608.2b + CR 122.5: with either target illegal, nothing is asked or moved.
#[test]
fn nesting_grounds_with_an_illegal_target_does_not_ask() {
    for bounce_source in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let db = shared_card_db().expect("the committed integration card fixture loads");
        let grounds = nesting_grounds(&mut scenario);
        scenario.with_mana_pool(P0, pool(&[ManaType::Colorless, ManaType::Blue]));
        let from = creature(&mut scenario, P0, "Donor", &[(PLUS, 2), (LORE, 2)]);
        let onto = creature(&mut scenario, P0, "Recipient", &[]);
        if bounce_source {
            for kind in [PLUS, LORE] {
                scenario.with_counter(onto, kind, 1);
            }
        }
        let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
        let mut runner = scenario.build();

        runner
            .act(GameAction::ActivateAbility {
                source_id: grounds,
                ability_index: 1,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Nesting Grounds");
        for target in [from, onto] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .expect("choose a counter-move target");
        }
        let on_stack = runner
            .state()
            .stack
            .last()
            .and_then(|entry| entry.ability())
            .expect("the move ability is on the stack");
        assert_eq!(
            on_stack.targets,
            [TargetRef::Object(from), TargetRef::Object(onto)]
        );

        let (bounced, survivor) = if bounce_source {
            (from, onto)
        } else {
            (onto, from)
        };
        let survivor_counts = [
            count(&runner, survivor, &PLUS),
            count(&runner, survivor, &LORE),
        ];
        let _ = runner.cast(unsummon).target_objects(&[bounced]).commit();
        runner.resolve_top();
        assert_eq!(runner.state().objects[&bounced].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&unsummon].zone, Zone::Graveyard);
        assert_eq!(runner.state().stack.len(), 1);

        runner.advance_until_stack_empty();

        assert_settled(&runner);
        assert_eq!(
            [
                count(&runner, survivor, &PLUS),
                count(&runner, survivor, &LORE),
            ],
            survivor_counts
        );
    }
}

#[test]
fn tidus_asks_for_the_kind_only_when_the_move_is_accepted() {
    for accept in [true, false] {
        let db = shared_card_db().expect("the committed integration card fixture loads");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let tidus = scenario.add_real_card(P0, "Tidus, Yuna's Guardian", Zone::Battlefield, db);
        let from = creature(&mut scenario, P0, "Donor", &[(PLUS, 1), (LORE, 1)]);
        let onto = creature(&mut scenario, P0, "Recipient", &[]);
        let mut runner = scenario.build();

        runner.advance_to_phase(Phase::BeginCombat);
        for target in [from, onto] {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { player: P0, .. }
            ));
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .expect("choose the counter-move target");
        }
        runner.resolve_top();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == tidus
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .expect("answer the optional move");

        if accept {
            assert_eq!(kind_options(&runner, P0).len(), 2);
            choose(&mut runner, MOVE_LORE);
        }

        assert_settled(&runner);
        let moved = u32::from(accept);
        assert_eq!(count(&runner, from, &LORE), 1 - moved);
        assert_eq!(count(&runner, onto, &LORE), moved);
        assert_eq!(count(&runner, from, &PLUS), 1);
        assert_eq!(count(&runner, onto, &PLUS), 0);
    }
}

#[test]
fn agents_toolkit_offers_every_kind_in_a_stable_order() {
    let flying = CounterType::Keyword(KeywordKind::Flying);
    let deathtouch = CounterType::Keyword(KeywordKind::Deathtouch);
    let kinds = [
        PLUS,
        flying.clone(),
        deathtouch.clone(),
        CounterType::Shield,
    ];

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let toolkit = scenario
        .add_artifact_from_oracle(P0, "Agent's Toolkit", AGENTS_TOOLKIT)
        .id();
    for kind in &kinds {
        scenario.with_counter(toolkit, kind.clone(), 1);
    }
    let entrant = scenario
        .add_creature_to_hand(P0, "Entrant", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![],
        })
        .id();
    let mut runner = scenario.build();

    let _ = runner.cast(entrant).accept_optional().resolve();

    assert_eq!(
        kind_options(&runner, P0),
        [
            MOVE_PLUS,
            "move a deathtouch counter",
            "move a flying counter",
            "move a shield counter",
        ]
    );
    choose(&mut runner, "move a flying counter");

    assert_settled(&runner);
    for kind in &kinds {
        let moved = u32::from(*kind == flying);
        assert_eq!(count(&runner, entrant, kind), moved, "{kind:?}");
        assert_eq!(count(&runner, toolkit, kind), 1 - moved, "{kind:?}");
    }
}

/// CR 608.2d: the ability's controller chooses, on any player's turn.
#[test]
fn leech_bonder_controller_chooses_on_an_opponents_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bonder = leech_bonder(&mut scenario);
    let from = creature(&mut scenario, P1, "Donor", &[(PLUS, 1), (LORE, 1)]);
    let onto = creature(&mut scenario, P0, "Recipient", &[]);
    let mut runner = scenario.build();
    tap(&mut runner, bonder);
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority to P0");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    activate(&mut runner, bonder, 0, [from, onto]);

    assert_eq!(kind_options(&runner, P0).len(), 2);
    choose(&mut runner, MOVE_LORE);

    assert_settled(&runner);
    assert_eq!(count(&runner, from, &LORE), 0);
    assert_eq!(count(&runner, onto, &LORE), 1);
    assert_eq!(count(&runner, from, &PLUS), 1);
    assert_eq!(count(&runner, onto, &PLUS), 0);
}

/// CR 800.4a + CR 122.5: a player may concede while the prompt is open. Their
/// permanent is no longer in the correct zone, so the counter stays put.
#[test]
fn leech_bonder_moves_nothing_onto_a_departed_players_creature() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bonder = leech_bonder(&mut scenario);
    let from = creature(&mut scenario, P0, "Donor", &[(PLUS, 1), (LORE, 1)]);
    let onto = creature(&mut scenario, P2, "Recipient", &[]);
    let mut runner = scenario.build();
    tap(&mut runner, bonder);

    activate(&mut runner, bonder, 0, [from, onto]);
    assert_eq!(kind_options(&runner, P0).len(), 2);

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while the prompt is open");
    assert_eq!(runner.state().objects[&onto].zone, Zone::Exile);
    assert_eq!(kind_options(&runner, P0).len(), 2);

    choose(&mut runner, MOVE_LORE);

    assert_settled(&runner);
    assert_eq!(count(&runner, from, &PLUS), 1);
    assert_eq!(count(&runner, from, &LORE), 1);
    assert_eq!(count(&runner, onto, &PLUS), 0);
    assert_eq!(count(&runner, onto, &LORE), 0);
}

/// Rikku's controller, with a `support` permanent of theirs, moves a counter
/// from P1's creature holding `held` onto their own creature.
fn rikku_steal(support: &str, held: &[(CounterType, u32)]) -> (GameRunner, ObjectId, ObjectId) {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless]));
    let rikku = scenario.add_real_card(P0, "Rikku, Resourceful Guardian", Zone::Battlefield, db);
    scenario.add_real_card(P0, support, Zone::Battlefield, db);
    let from = creature(&mut scenario, P1, "Donor", held);
    let onto = creature(&mut scenario, P0, "Recipient", &[]);
    let mut runner = scenario.build();
    activate(&mut runner, rikku, 0, [from, onto]);
    (runner, from, onto)
}

#[test]
fn rikku_does_not_offer_a_kind_that_cannot_be_removed() {
    let (mut runner, from, onto) = rikku_steal(
        "Fear of Sleep Paralysis",
        &[(STUN, 1), (PLUS, 1), (LORE, 1)],
    );

    let mut options = kind_options(&runner, P0);
    options.sort();
    assert_eq!(options, [MOVE_PLUS, MOVE_LORE]);
    choose(&mut runner, MOVE_PLUS);

    assert_settled(&runner);
    assert_eq!(count(&runner, onto, &PLUS), 1);
    assert_eq!(count(&runner, from, &STUN), 1);
    assert_eq!(count(&runner, from, &LORE), 1);
}

#[test]
fn rikku_moves_the_only_removable_kind_without_asking() {
    let (runner, from, onto) = rikku_steal("Fear of Sleep Paralysis", &[(STUN, 1), (PLUS, 1)]);

    assert_settled(&runner);
    assert_eq!(count(&runner, from, &PLUS), 0);
    assert_eq!(count(&runner, onto, &PLUS), 1);
    assert_eq!(count(&runner, from, &STUN), 1);
    assert_eq!(count(&runner, onto, &STUN), 0);
}

#[test]
fn rikku_moves_the_only_placeable_kind_without_asking() {
    let (runner, from, onto) = rikku_steal("Darksteel Angel", &[(MINUS, 1), (LORE, 1)]);

    assert_settled(&runner);
    assert_eq!(count(&runner, from, &LORE), 0);
    assert_eq!(count(&runner, onto, &LORE), 1);
    assert_eq!(count(&runner, from, &MINUS), 1);
    assert_eq!(count(&runner, onto, &MINUS), 0);
}
