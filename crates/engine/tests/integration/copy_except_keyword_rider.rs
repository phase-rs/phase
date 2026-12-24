//! CR 707.9a: a copy exception that ends its characteristic list with
//! "with <keywords>" grants those keywords as part of the copy. The keyword
//! words are never creature types.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const SAURON: &str = "Menace\nWhenever Sauron attacks, exile target creature card from your graveyard. Create a tapped and attacking token that's a copy of that card, except it's a 3/3 black Wraith with menace. At the beginning of the next end step, exile that token unless Sauron is your Ring-bearer.";

/// CR 205.3m: the creature-type catalog a "replaces its creature types" copy
/// exception wipes against. `GameScenario` leaves it empty.
fn seed_creature_types(runner: &mut GameRunner) {
    runner.state_mut().all_creature_types = ["Bear", "Wraith", "Dinosaur"]
        .into_iter()
        .map(String::from)
        .collect();
}

fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect()
}

/// The resolution finished: the stack is empty and a player has priority, with
/// no prompt left unanswered.
fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "back to priority: {:?}",
        runner.state().waiting_for
    );
}

/// The copied Grizzly Bears token carries the exception's P/T, color, the one
/// named creature type and the keyword, and no type made of "with" or the
/// keyword's name.
fn assert_excepted_copy(
    runner: &GameRunner,
    token: ObjectId,
    pt: (i32, i32),
    color: ManaColor,
    subtype: &str,
    keyword: Keyword,
) {
    let object = &runner.state().objects[&token];
    assert_eq!(object.name, "Grizzly Bears");
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(pt.0), Some(pt.1))
    );
    assert_eq!(object.color, vec![color]);
    assert_eq!(object.card_types.subtypes, vec![subtype.to_string()]);
    assert!(
        object.has_keyword(&keyword),
        "the token has {keyword:?}: {:?}",
        object.keywords
    );
}

/// CR 707.9a + CR 707.9b: Sauron attacks and exiles a Grizzly Bears from its
/// controller's graveyard. The tapped, attacking token is a 3/3 black Wraith
/// with menace.
#[test]
fn sauron_creates_a_black_wraith_with_menace() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sauron = scenario
        .add_creature_from_oracle(P0, "Sauron, the Necromancer", 4, 4, SAURON)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        })
        .as_legendary()
        .id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(sauron, AttackTarget::Player(P1))])
        .expect("Sauron attacks");
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    let tokens = tokens(&runner);
    assert_eq!(tokens.len(), 1, "one token copy");
    let token = tokens[0];
    assert!(runner.state().objects[&token].tapped);
    assert_excepted_copy(
        &runner,
        token,
        (3, 3),
        ManaColor::Black,
        "Wraith",
        Keyword::Menace,
    );
}

const KAYA: &str = "Hexproof\n[+2]: Each opponent loses 3 life and you gain 3 life.\n[0]: You draw two cards. Then each opponent may scry 1.\n[\u{2212}3]: Exile target creature or enchantment. If it wasn't an Aura, create a token that's a copy of it, except it's a 1/1 white Spirit creature with flying in addition to its other types.";

const WILL_OF_THE_TEMUR: &str = "Choose one. If you control a commander as you cast this spell, you may choose both instead.\n• Create a token that's a copy of target permanent, except it's a 4/4 Dragon creature with flying in addition to its other types.\n• Target player draws cards equal to the greatest mana value among permanents you control.";

/// CR 707.9a + CR 707.9b: Kaya's [-3] exiles an opposing Grizzly Bears and
/// copies it as a 1/1 white Spirit with flying that keeps its Bear type.
#[test]
fn kaya_creates_a_white_spirit_with_flying() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaya = scenario
        .add_planeswalker_from_oracle(P0, "Kaya, Intangible Slayer", "Kaya", 6, KAYA)
        .id();
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);
    let minus_three = runner.state().objects[&kaya]
        .abilities
        .iter()
        .position(|ability| {
            ability.cost == Some(engine::types::ability::AbilityCost::Loyalty { amount: -3 })
        })
        .expect("Kaya has a [-3]");
    runner
        .activate(kaya, minus_three)
        .target_objects(&[bears])
        .resolve();
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    let tokens = tokens(&runner);
    assert_eq!(tokens.len(), 1, "one token copy");
    let token = &runner.state().objects[&tokens[0]];
    assert_eq!(token.name, "Grizzly Bears");
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(1), Some(1))
    );
    assert_eq!(token.color, vec![ManaColor::White]);
    let mut subtypes = token.card_types.subtypes.clone();
    subtypes.sort();
    assert_eq!(subtypes, vec!["Bear".to_string(), "Spirit".to_string()]);
    assert!(token.has_keyword(&Keyword::Flying));
}

/// CR 707.9a + CR 707.9b: Will of the Temur's first mode copies a Grizzly
/// Bears as a 4/4 Dragon with flying that keeps its Bear type and color.
#[test]
fn will_of_the_temur_creates_a_dragon_with_flying() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let will = scenario
        .add_spell_to_hand_from_oracle(P0, "Will of the Temur", false, WILL_OF_THE_TEMUR)
        .with_mana_cost(ManaCost::Cost {
            generic: 5,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);
    runner
        .cast(will)
        .modes(&[0])
        .target_objects(&[bears])
        .resolve();
    assert_resolved(&runner);
    let tokens = tokens(&runner);
    assert_eq!(tokens.len(), 1, "one token copy");
    let token = &runner.state().objects[&tokens[0]];
    assert_eq!(token.name, "Grizzly Bears");
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
    assert_eq!(token.color, vec![ManaColor::Green]);
    let mut subtypes = token.card_types.subtypes.clone();
    subtypes.sort();
    assert_eq!(subtypes, vec!["Bear".to_string(), "Dragon".to_string()]);
    assert!(token.has_keyword(&Keyword::Flying));
}
