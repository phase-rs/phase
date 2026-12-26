//! CR 115.9b + CR 601.2f: a spell cost modifier's "that target ..." clause is
//! read whole or refused, including clauses that name a player (Infectious
//! Curse, Monastery Siege; phase-rs/phase#12745).

use engine::game::effects::attach::attach_to_player;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::ability::{
    ControllerRef, Effect, FilterProp, StaticCondition, TargetFilter, TargetRef, TypeFilter,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const INFECTIOUS_CURSE: &str = "Enchant player\nSpells you cast that target enchanted player cost {1} less to cast.\nAt the beginning of enchanted player's upkeep, that player loses 1 life and you gain 1 life.";
const MONASTERY_SIEGE: &str = "As this enchantment enters, choose Khans or Dragons.\n• Khans — At the beginning of your draw step, draw an additional card, then discard a card.\n• Dragons — Spells your opponents cast that target you or a permanent you control cost {2} more to cast.";
const VOLCANIC_HAMMER: &str = "Volcanic Hammer deals 3 damage to any target.";
const CONE_OF_FLAME: &str = "Cone of Flame deals 1 damage to any target, 2 damage to another target, and 3 damage to a third target.";
const PIERCED_HEART: &str = "Enchant player\nAt the beginning of enchanted player's upkeep, this Aura deals 1 damage to that player or a planeswalker that player controls.";
const LIGHTNING_STRIKE: &str = "Lightning Strike deals 3 damage to any target.";

fn red_cost(generic: u32, red: usize) -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Red; red],
        generic,
    }
}

fn unit(mana: ManaType) -> ManaUnit {
    ManaUnit::new(mana, ObjectId(0), false, vec![])
}

fn red(n: usize) -> Vec<ManaUnit> {
    std::iter::repeat_n(unit(ManaType::Red), n).collect()
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, mana: Vec<ManaUnit>) {
    for unit in mana {
        let _ = runner.state_mut().add_mana_to_pool(player, unit);
    }
}

fn pool(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player")
        .mana_pool
        .total()
}

fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn curse(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Infectious Curse", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura", "Curse"])
        .from_oracle_text_with_keywords(&["enchant"], INFECTIOUS_CURSE)
        .id()
}

fn attach(runner: &mut GameRunner, curse: ObjectId, player: PlayerId) {
    attach_to_player(runner.state_mut(), curse, player);
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(player))
    );
}

fn hammer(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Volcanic Hammer", false, VOLCANIC_HAMMER)
        .with_mana_cost(red_cost(1, 1))
        .id()
}

fn cone(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Cone of Flame", false, CONE_OF_FLAME)
        .with_mana_cost(red_cost(3, 2))
        .id()
}

fn strike(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Lightning Strike", true, LIGHTNING_STRIKE)
        .with_mana_cost(red_cost(1, 1))
        .id()
}

fn pierced_heart(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand(P0, "Curse of the Pierced Heart", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura", "Curse"])
        .with_mana_cost(red_cost(1, 1))
        .from_oracle_text_with_keywords(&["enchant"], PIERCED_HEART)
        .id()
}

/// P0 controls Infectious Curse on P1, holds the spell `add` creates and has
/// `mana` in the pool.
fn curse_board(
    mana: usize,
    add: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = three_players();
    let curse = curse(&mut scenario);
    let spell = add(&mut scenario);
    scenario.with_mana_pool(P0, red(mana));
    let mut runner = scenario.build();
    attach(&mut runner, curse, P1);
    (runner, curse, spell)
}

fn cast_action(runner: &GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode,
    }
}

/// Cast `spell`, answering its target prompts from `targets` in order. The mana
/// `caster` spent, or `None` when the cast did not complete.
fn cast(
    runner: &mut GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    targets: &[TargetRef],
) -> Option<usize> {
    let before = pool(runner, caster);
    let mut answers = targets.iter();
    let mut action = cast_action(runner, spell, CastPaymentMode::Auto);
    loop {
        runner.act(action).ok()?;
        action = match runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(answers.next().expect("an unanswered target prompt").clone()),
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            _ => break,
        };
    }
    let state = runner.state();
    let completed = state.objects[&spell].zone == Zone::Stack
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
        && !state.cancelled_casts.contains(&spell);
    completed.then(|| before - pool(runner, caster))
}

fn offered(runner: &GameRunner, spell: ObjectId) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == spell))
}

fn give_priority_to(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

#[test]
fn a_spell_that_targets_the_enchanted_player_costs_one_less() {
    let (mut runner, _, spell) = curse_board(2, hammer);
    assert_eq!(
        cast(&mut runner, P0, spell, &[TargetRef::Player(P1)]),
        Some(1)
    );

    let (mut runner, _, spell) = curse_board(1, hammer);
    assert!(offered(&runner, spell));
    assert_eq!(
        cast(&mut runner, P0, spell, &[TargetRef::Player(P1)]),
        Some(1)
    );
}

#[test]
fn other_targets_pay_full_cost() {
    for player in [P0, P2] {
        let (mut runner, _, spell) = curse_board(2, hammer);
        assert_eq!(
            cast(&mut runner, P0, spell, &[TargetRef::Player(player)]),
            Some(2)
        );
    }

    let mut scenario = three_players();
    let curse = curse(&mut scenario);
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let spell = hammer(&mut scenario);
    scenario.with_mana_pool(P0, red(2));
    let mut runner = scenario.build();
    attach(&mut runner, curse, P1);
    assert_eq!(
        cast(&mut runner, P0, spell, &[TargetRef::Object(bear)]),
        Some(2)
    );

    let (mut runner, _, spell) = curse_board(1, hammer);
    assert_eq!(cast(&mut runner, P0, spell, &[TargetRef::Player(P2)]), None);
    assert_eq!(pool(&runner, P0), 1);
}

#[test]
fn several_targets_count_once() {
    for (first, last, paid) in [(P1, P2, 4), (P0, P2, 5)] {
        let mut scenario = three_players();
        let curse = curse(&mut scenario);
        let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
        let spell = cone(&mut scenario, P0);
        scenario.with_mana_pool(P0, red(5));
        let mut runner = scenario.build();
        attach(&mut runner, curse, P1);
        let targets = [
            TargetRef::Player(first),
            TargetRef::Object(bear),
            TargetRef::Player(last),
        ];
        assert_eq!(cast(&mut runner, P0, spell, &targets), Some(paid));
    }
}

#[test]
fn an_aura_spell_that_targets_the_enchanted_player_costs_one_less() {
    for (player, paid) in [(P1, 1), (P2, 2)] {
        let (mut runner, _, spell) = curse_board(2, pierced_heart);
        assert_eq!(
            cast(&mut runner, P0, spell, &[TargetRef::Player(player)]),
            Some(paid)
        );
    }
}

#[test]
fn an_aura_only_the_discount_pays_for_is_offered() {
    let (mut runner, _, spell) = curse_board(1, pierced_heart);
    assert!(offered(&runner, spell));
    assert_eq!(
        cast(&mut runner, P0, spell, &[TargetRef::Player(P1)]),
        Some(1)
    );

    let mut scenario = three_players();
    let spell = pierced_heart(&mut scenario);
    scenario.with_mana_pool(P0, red(1));
    let runner = scenario.build();
    assert!(!offered(&runner, spell));
}

#[test]
fn the_discount_follows_the_curse() {
    for (player, paid) in [(P2, 1), (P1, 2)] {
        let (mut runner, curse, spell) = curse_board(2, hammer);
        attach(&mut runner, curse, P2);
        assert_eq!(
            cast(&mut runner, P0, spell, &[TargetRef::Player(player)]),
            Some(paid)
        );
    }
}

#[test]
fn the_discount_ends_when_the_curse_leaves() {
    let mut scenario = three_players();
    let curse = curse(&mut scenario);
    let first = hammer(&mut scenario);
    let second = hammer(&mut scenario);
    scenario.with_mana_pool(P0, red(4));
    let mut runner = scenario.build();
    attach(&mut runner, curse, P1);

    assert_eq!(
        cast(&mut runner, P0, first, &[TargetRef::Player(P1)]),
        Some(1)
    );
    runner.advance_until_stack_empty();
    engine::game::zones::move_to_zone(runner.state_mut(), curse, Zone::Graveyard, &mut Vec::new());
    assert_eq!(
        cast(&mut runner, P0, second, &[TargetRef::Player(P1)]),
        Some(2)
    );
}

/// CR 601.2f: the total cost is locked in once determined.
#[test]
fn the_determined_cost_survives_the_curse_moving_during_payment() {
    for (player, locked, paid) in [(P1, red_cost(0, 1), 1), (P2, red_cost(1, 1), 2)] {
        let (mut runner, curse, spell) = curse_board(2, hammer);
        let action = cast_action(&runner, spell, CastPaymentMode::Manual);
        runner.act(action).expect("begin the cast");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            })
            .expect("choose the target");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        assert_eq!(
            runner.state().pending_cast.as_ref().map(|p| &p.cost),
            Some(&locked)
        );
        attach(&mut runner, curse, P2);
        assert_eq!(
            runner.state().pending_cast.as_ref().map(|p| &p.cost),
            Some(&locked)
        );
        runner.act(GameAction::PassPriority).expect("pay");
        assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
        assert_eq!(pool(&runner, P0), 2 - paid);
    }
}

#[test]
fn only_spells_the_curse_controller_casts_are_discounted() {
    let mut scenario = three_players();
    let curse = curse(&mut scenario);
    let own = strike(&mut scenario, P0);
    let theirs = strike(&mut scenario, P2);
    scenario.with_mana_pool(P0, red(2));
    scenario.with_mana_pool(P2, red(2));
    let mut runner = scenario.build();
    attach(&mut runner, curse, P1);

    assert_eq!(
        cast(&mut runner, P0, own, &[TargetRef::Player(P1)]),
        Some(1)
    );
    give_priority_to(&mut runner, P2);
    assert_eq!(
        cast(&mut runner, P2, theirs, &[TargetRef::Player(P1)]),
        Some(2)
    );
}

#[test]
fn each_curse_discounts_for_its_own_controller() {
    let board = |add: &dyn Fn(&mut GameScenario) -> ObjectId| {
        let mut scenario = three_players();
        let on_p1 = curse(&mut scenario);
        let on_p2 = curse(&mut scenario);
        let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
        let spell = add(&mut scenario);
        scenario.with_mana_pool(P0, red(5));
        let mut runner = scenario.build();
        attach(&mut runner, on_p1, P1);
        attach(&mut runner, on_p2, P2);
        (runner, on_p1, bear, spell)
    };

    for player in [P1, P2] {
        let (mut runner, _, _, spell) = board(&hammer);
        assert_eq!(
            cast(&mut runner, P0, spell, &[TargetRef::Player(player)]),
            Some(1)
        );
    }

    let (mut runner, _, bear, spell) = board(&|s| cone(s, P0));
    let targets = [
        TargetRef::Player(P1),
        TargetRef::Object(bear),
        TargetRef::Player(P2),
    ];
    assert_eq!(cast(&mut runner, P0, spell, &targets), Some(3));

    // CR 109.5: "you" is the Curse's current controller.
    let mut scenario = three_players();
    let on_p1 = curse(&mut scenario);
    let own = strike(&mut scenario, P0);
    let theirs = strike(&mut scenario, P2);
    scenario.with_mana_pool(P0, red(2));
    scenario.with_mana_pool(P2, red(2));
    let mut runner = scenario.build();
    attach(&mut runner, on_p1, P1);
    {
        let state = runner.state_mut();
        let object = state.objects.get_mut(&on_p1).expect("curse");
        object.base_controller = Some(P2);
        object.controller = P2;
        state.layers_dirty.mark_full();
        evaluate_layers(state);
    }
    assert_eq!(runner.state().objects[&on_p1].controller, P2);
    assert_eq!(
        cast(&mut runner, P0, own, &[TargetRef::Player(P1)]),
        Some(2)
    );
    give_priority_to(&mut runner, P2);
    assert_eq!(
        cast(&mut runner, P2, theirs, &[TargetRef::Player(P1)]),
        Some(1)
    );
}

struct SiegeBoard {
    runner: GameRunner,
    own_creature: ObjectId,
    casters_creature: ObjectId,
    spell: ObjectId,
    caster: PlayerId,
}

/// P0 casts Monastery Siege and chooses Dragons, then `caster` has priority
/// with the spell `add` creates.
fn siege_board(caster: PlayerId, add: impl FnOnce(&mut GameScenario) -> ObjectId) -> SiegeBoard {
    let mut scenario = three_players();
    let siege = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Monastery Siege", MONASTERY_SIEGE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    let own_creature = scenario.add_creature(P0, "Ward", 2, 2).id();
    let casters_creature = scenario.add_creature(P1, "Bear", 2, 2).id();
    let spell = add(&mut scenario);
    scenario.with_mana_pool(
        P0,
        vec![
            unit(ManaType::Blue),
            unit(ManaType::Colorless),
            unit(ManaType::Colorless),
        ],
    );
    let mut runner = scenario.build();
    assert_eq!(cast(&mut runner, P0, siege, &[]), Some(3));
    for _ in 0..16 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseOption {
            choice: "Dragons".to_string(),
        })
        .expect("choose Dragons");
    add_mana(&mut runner, caster, red(9));
    if caster != P0 {
        give_priority_to(&mut runner, caster);
    }
    SiegeBoard {
        runner,
        own_creature,
        casters_creature,
        spell,
        caster,
    }
}

#[test]
fn monastery_siege_taxes_only_spells_that_target_you_or_your_permanent() {
    type Pick = fn(&SiegeBoard) -> TargetRef;
    let cases: [(PlayerId, Pick, usize); 5] = [
        (P1, |_| TargetRef::Player(P0), 4),
        (P1, |b| TargetRef::Object(b.own_creature), 4),
        (P1, |_| TargetRef::Player(P2), 2),
        (P1, |b| TargetRef::Object(b.casters_creature), 2),
        (P0, |_| TargetRef::Player(P0), 2),
    ];
    for (caster, pick, paid) in cases {
        let mut board = siege_board(caster, |s| strike(s, caster));
        let target = pick(&board);
        assert_eq!(
            cast(&mut board.runner, board.caster, board.spell, &[target]),
            Some(paid)
        );
    }

    // Once per spell, not per target.
    let mut board = siege_board(P1, |s| cone(s, P1));
    let targets = [
        TargetRef::Player(P0),
        TargetRef::Object(board.own_creature),
        TargetRef::Player(P2),
    ];
    assert_eq!(
        cast(&mut board.runner, board.caster, board.spell, &targets),
        Some(7)
    );
}

fn parse(text: &str, name: &str, card_type: &str) -> engine::parser::oracle::ParsedAbilities {
    parse_oracle_text(text, name, &[], &[card_type.to_string()], &[])
}

fn spell_filters(text: &str, name: &str) -> Vec<Option<TargetFilter>> {
    parse(text, name, "Creature")
        .statics
        .into_iter()
        .filter_map(|definition| match definition.mode {
            StaticMode::ModifyCost { spell_filter, .. } => Some(spell_filter),
            _ => None,
        })
        .collect()
}

/// SHAPE: an unread clause yields no cost modifier and stays visible as a gap.
#[test]
fn an_unread_target_clause_is_refused() {
    let parsed = parse(
        "Spells you cast that target frobnicated player cost {1} less to cast.",
        "Frobnicator",
        "Enchantment",
    );
    assert!(!parsed
        .statics
        .iter()
        .any(|s| matches!(s.mode, StaticMode::ModifyCost { .. })));
    assert!(parsed
        .abilities
        .iter()
        .any(|a| matches!(*a.effect, Effect::Unimplemented { .. })));

    let torch = parse(
        "As long as Kaervek's Torch is on the stack, spells that target it cost {2} more to cast.\nKaervek's Torch deals X damage to any target.",
        "Kaervek's Torch",
        "Sorcery",
    );
    assert!(!torch
        .statics
        .iter()
        .any(|s| matches!(s.mode, StaticMode::ModifyCost { .. })));
    assert!(torch
        .statics
        .iter()
        .any(|s| matches!(s.condition, Some(StaticCondition::Unrecognized { .. }))));
}

/// SHAPE: clauses that already parsed keep their filters.
#[test]
fn readable_target_clauses_keep_their_filters() {
    let targets = |filter: TargetFilter| {
        Some(TargetFilter::Typed(TypedFilter::card().properties(vec![
            FilterProp::Targets {
                filter: Box::new(filter),
            },
        ])))
    };
    let yours = |filter: TypedFilter| TargetFilter::Typed(filter.controller(ControllerRef::You));

    assert_eq!(
        spell_filters(
            "Flying\nSpells your opponents cast that target this creature cost {2} more to cast.",
            "Boreal Elemental",
        ),
        vec![targets(TargetFilter::SelfRef)]
    );
    assert_eq!(
        spell_filters(
            "Trample, lifelink\nSpells you cast that target this creature cost {2} less to cast.\nSpells your opponents cast that target this creature cost {2} more to cast.",
            "Elderwood Scion",
        ),
        vec![targets(TargetFilter::SelfRef), targets(TargetFilter::SelfRef)]
    );
    assert_eq!(
        spell_filters(
            "Flying\nSpells your opponents cast that target one or more commanders you control cost {3} more to cast.\nPartner (You can have two commanders if both have partner.)",
            "Esior, Wardwing Familiar",
        ),
        vec![targets(yours(
            TypedFilter::permanent().properties(vec![FilterProp::IsCommander])
        ))]
    );
    assert_eq!(
        spell_filters(
            "Spells your opponents cast that target a creature or planeswalker you control cost {2} more to cast.\n[−2]: Create a 2/2 blue Wizard creature token. Draw a card, then discard a card.",
            "Kasmina, Enigmatic Mentor",
        ),
        vec![targets(TargetFilter::Or {
            filters: vec![
                yours(TypedFilter::creature()),
                yours(TypedFilter::new(TypeFilter::Planeswalker)),
            ],
        })]
    );
    assert_eq!(
        spell_filters(
            "Lifelink\nMenace (This creature can't be blocked except by two or more creatures.)\nSpells you cast that target a creature cost {2} less to cast.",
            "Killian, Ink Duelist",
        ),
        vec![targets(TargetFilter::Typed(TypedFilter::creature()))]
    );
}
