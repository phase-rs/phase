//! Bilbo, Fellow Conspirator — subtype-gated additional-token replacement.
//!
//! CR references verified against `docs/MagicCompRules.txt`:
//! - CR 614.1a: "instead" identifies a replacement effect.
//! - CR 614.5-6: a replacement gets one opportunity for an event, and the
//!   modified event happens instead of the original event.
//! - CR 109.5: "you" on Bilbo means Bilbo's controller.
//! - CR 111.1-2: token creation and ownership/controller semantics.
//! - CR 111.10a-b: predefined Treasure and Food tokens.

use std::collections::HashSet;

use engine::game::effects::token::apply_create_token_after_replacement;
use engine::game::object_reads::Reader;
use engine::game::replacement::{replace_event, ReplacementResult};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::{
    EtbTapState, ProposedEvent, TokenCharacteristics, TokenHostRequest, TokenSpec,
};
use engine::types::replacements::ReplacementEvent;

const BILBO: &str =
    "If you would create a Food token, instead create a Food token and a Treasure token.";
const ACADEMY_MANUFACTOR: &str =
    "If you would create a Clue, Food, or Treasure token, instead create one of each.";
const TOUGH_COOKIE: &str = "When this creature enters, create a Food token. (It's an artifact with \"{2}, {T}, Sacrifice this token: You gain 3 life.\")\n{2}{G}: Until end of turn, target noncreature artifact you control becomes a 4/4 artifact creature.\n{2}, {T}, Sacrifice this creature: You gain 3 life.";
const CACKLING_COUNTERPART: &str = "Create a token that's a copy of target creature you control.\nFlashback {5}{U}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn scenario_with_parsed_bilbo() -> GameRunner {
    let parsed = parse_oracle_text(BILBO, "Bilbo, Fellow Conspirator", &[], &[], &[]);
    assert!(
        parsed.abilities.is_empty(),
        "positive reach guard: Bilbo must not fall back to an effect ability"
    );
    assert!(
        parsed
            .replacements
            .iter()
            .any(|replacement| replacement.event == ReplacementEvent::CreateToken),
        "positive reach guard: verbatim Bilbo Oracle must produce CreateToken replacement"
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Bilbo, Fellow Conspirator", 2, 3, BILBO);
    scenario.build()
}

fn artifact_token_spec(subtype: &str, controller: PlayerId) -> TokenSpec {
    TokenSpec {
        required_attack: None,
        blocking_attacker: None,
        blocking_attacker_incarnation: None,
        blocking_choice: Default::default(),
        characteristics: TokenCharacteristics {
            display_name: subtype.to_string(),
            power: None,
            toughness: None,
            loyalty: None,
            core_types: vec![CoreType::Artifact],
            subtypes: vec![subtype.to_string()],
            supertypes: Vec::new(),
            colors: Vec::new(),
            keywords: Vec::new(),
        },
        script_name: subtype.to_string(),
        static_abilities: Vec::new(),
        enter_with_counters: Vec::new(),
        tapped: false,
        enters_attacking: false,
        attack_request: engine::types::proposed_event::TokenAttackRequest::Unspecified,
        sacrifice_at: None,
        source_id: engine::types::identifiers::ObjectId(0),
        controller,
        attach_to: TokenHostRequest::NotRequested,
        copied_face: None,
    }
}

fn create_token_batch(runner: &mut GameRunner, owner: PlayerId, subtype: &str, count: u32) {
    let proposed = ProposedEvent::CreateToken {
        redirected_to: None,
        owner,
        spec: Box::new(artifact_token_spec(subtype, owner)),
        copy: None,
        enter_tapped: EtbTapState::Unspecified,
        count,
        appended: Vec::new(),
        applied: HashSet::new(),
    };
    let mut events: Vec<GameEvent> = Vec::new();
    match replace_event(runner.state_mut(), proposed, &mut events) {
        ReplacementResult::Execute(event) => {
            apply_create_token_after_replacement(runner.state_mut(), event, &mut events);
        }
        other => panic!("token creation should execute, got {other:?}"),
    }
}

fn token_count(runner: &GameRunner, owner: PlayerId, subtype: &str) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.is_token
                && object.owner == owner
                && object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|actual| actual.eq_ignore_ascii_case(subtype))
        })
        .count()
}

#[test]
fn controllers_two_food_batch_creates_two_food_and_two_treasure() {
    let mut runner = scenario_with_parsed_bilbo();

    create_token_batch(&mut runner, P0, "Food", 2);

    assert_eq!(token_count(&runner, P0, "Food"), 2);
    assert_eq!(token_count(&runner, P0, "Treasure"), 2);
}

#[test]
fn controllers_non_food_batch_is_unchanged() {
    let mut runner = scenario_with_parsed_bilbo();

    create_token_batch(&mut runner, P0, "Clue", 2);

    assert_eq!(token_count(&runner, P0, "Clue"), 2);
    assert_eq!(token_count(&runner, P0, "Treasure"), 0);
}

#[test]
fn opponents_food_batch_is_unchanged() {
    let mut runner = scenario_with_parsed_bilbo();

    create_token_batch(&mut runner, P1, "Food", 2);

    assert_eq!(token_count(&runner, P1, "Food"), 2);
    assert_eq!(token_count(&runner, P1, "Treasure"), 0);
}

/// CR 614.1a + CR 614.6 + CR 111.10a + CR 111.10b + CR 707.2: Bilbo's wording
/// ("instead create a Food token and a Treasure token") is a full replacement,
/// not an appender. Copying Tough Cookie (a 2/2 Food Golem artifact creature)
/// produces 1 predefined noncreature Food and 1 predefined noncreature Treasure
/// — 0 Tough Cookie copies, 0 creatures, 0 Golems, and 0 Tough Cookie ETB
/// triggers.
#[test]
fn bilbo_replaces_food_creature_copy_with_predefined_food_and_treasure() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Bilbo, Fellow Conspirator", 2, 3, BILBO);
    let cookie = scenario
        .add_creature(P0, "Tough Cookie", 2, 2)
        .as_artifact_creature()
        .with_subtypes(vec!["Food", "Golem"])
        .from_oracle_text(TOUGH_COOKIE)
        .id();
    let counterpart = scenario
        .add_spell_to_hand_from_oracle(P0, "Cackling Counterpart", true, CACKLING_COUNTERPART)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(counterpart).target_object(cookie).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected Priority boundary, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        runner.state().stack.is_empty(),
        "CR 614.6: replaced Tough Cookie copy must not queue its ETB Food trigger"
    );

    let p0_tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|obj| obj.is_token && obj.controller == P0)
        .collect();
    assert_eq!(
        p0_tokens.len(),
        2,
        "CR 614.1a: Bilbo produces exactly 1 Food and 1 Treasure"
    );
    assert_eq!(token_count(&runner, P0, "Food"), 1);
    assert_eq!(token_count(&runner, P0, "Treasure"), 1);
    for token in &p0_tokens {
        assert_eq!(
            token.card_types.core_types,
            vec![CoreType::Artifact],
            "CR 614.6: replaced token {} must be a noncreature artifact, got {:?}",
            token.name,
            token.card_types.core_types
        );
        assert_eq!(token.power(Reader::Outside), None);
        assert_eq!(token.toughness(Reader::Outside), None);
        assert_ne!(token.name, "Tough Cookie");
        assert!(
            !token.card_types.subtypes.iter().any(|s| s == "Golem"),
            "CR 614.6: Golem subtype must not survive replacement"
        );
    }
}

/// CR 614.5 + CR 616.1f (Bilbo ruling: "If you somehow control two Bilbo,
/// Fellow Conspirators and would create some number of Food tokens, you will
/// instead create that many Food tokens and twice that many Treasure tokens"):
/// the second Bilbo matches only the Food batch and leaves the first Bilbo's
/// Treasure batch untouched, with no redundant CR 616.1 ordering prompt.
#[test]
fn two_bilbos_create_one_food_and_two_treasures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Two non-legendary Bilbos (e.g. Mirror Box / Spark Double) per official ruling.
    scenario.add_creature_from_oracle(P0, "Bilbo, Fellow Conspirator", 2, 3, BILBO);
    scenario.add_creature_from_oracle(P0, "Bilbo, Fellow Conspirator", 2, 3, BILBO);
    let cookie = scenario
        .add_creature_to_hand(P0, "Tough Cookie", 2, 2)
        .as_artifact_creature()
        .with_subtypes(vec!["Food", "Golem"])
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text(TOUGH_COOKIE)
        .id();
    let mut runner = scenario.build();

    runner.cast(cookie).resolve();
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        runner.advance_until_stack_empty();
    }

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "two Bilbos commute and must not surface a redundant ordering prompt, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(token_count(&runner, P0, "Food"), 1);
    assert_eq!(token_count(&runner, P0, "Treasure"), 2);
}

/// CR 616.1 + CR 616.1f + CR 614.6: Bilbo + Academy Manufactor do not commute
/// on a Food creation event:
/// - Bilbo first: 1 Food -> [1 Food, 1 Treasure] -> Manufactor replaces BOTH
///   matching batches -> 2 Clues, 2 Foods, 2 Treasures.
/// - Manufactor first: 1 Food -> [1 Food, 1 Clue, 1 Treasure] -> Bilbo replaces
///   only the Food batch -> 1 Clue, 1 Food, 2 Treasures.
#[test]
fn bilbo_and_manufactor_order_is_material() {
    for (first, expected_clues, expected_foods, expected_treasures) in [
        ("Bilbo, Fellow Conspirator", 2, 2, 2),
        ("Academy Manufactor", 1, 1, 2),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P0, "Bilbo, Fellow Conspirator", 2, 3, BILBO);
        scenario
            .add_creature_from_oracle(P0, "Academy Manufactor", 1, 3, ACADEMY_MANUFACTOR)
            .as_artifact_creature();
        let cookie = scenario
            .add_creature_to_hand(P0, "Tough Cookie", 2, 2)
            .as_artifact_creature()
            .with_subtypes(vec!["Food", "Golem"])
            .with_mana_cost(ManaCost::zero())
            .from_oracle_text(TOUGH_COOKIE)
            .id();
        let mut runner = scenario.build();

        runner.cast(cookie).resolve();
        while !runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            runner
                .act(GameAction::PassPriority)
                .expect("resolve Tough Cookie ETB trigger");
        }

        let WaitingFor::ReplacementChoice {
            player,
            kind,
            candidates,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!(
                "CR 616.1: Bilbo + Manufactor must surface ordering choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0);
        assert_eq!(kind, ReplacementChoiceKind::Order);
        assert_eq!(candidates.len(), 2);
        let index = candidates
            .iter()
            .position(|c| c.source_name == first)
            .unwrap_or_else(|| panic!("{first} must be offered, got {candidates:?}"));
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose replacement order");
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && !runner.state().stack.is_empty()
        {
            runner.advance_until_stack_empty();
        }

        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected settled Priority for {first} first, got {:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            token_count(&runner, P0, "Clue"),
            expected_clues,
            "{first} first: Clue count"
        );
        assert_eq!(
            token_count(&runner, P0, "Food"),
            expected_foods,
            "{first} first: Food count"
        );
        assert_eq!(
            token_count(&runner, P0, "Treasure"),
            expected_treasures,
            "{first} first: Treasure count"
        );
    }
}
