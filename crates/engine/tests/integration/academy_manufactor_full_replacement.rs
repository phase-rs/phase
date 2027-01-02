//! GitHub issue #11672 — Vraska, Soul of Stone & Academy Manufactor full
//! multi-token substitution (`ensure_token_specs`) through the production
//! pipeline.
//!
//! CR references verified against `docs/MagicCompRules.txt`:
//! - CR 109.5: "you" on a replacement effect refers to its controller.
//! - CR 111.1 + CR 111.2: token creation, ownership, and controller semantics.
//! - CR 111.10a / CR 111.10b / CR 111.10f: predefined Treasure, Food, and Clue
//!   artifact tokens with their intrinsic activated abilities.
//! - CR 506.3a: a noncreature permanent put onto the battlefield attacking or
//!   blocking enters the battlefield, but not attacking or blocking.
//! - CR 508.4: creatures put onto the battlefield attacking enter attacking the
//!   chosen/named defender.
//! - CR 603.7: delayed triggered abilities created by a token instruction
//!   ("Exile the token at end of combat") still track all replaced tokens.
//! - CR 614.1a + CR 614.5 + CR 614.6: replacement effects replace the event
//!   entirely (no original characteristics or copy body survive), apply at most
//!   once per event, and preserve creating-instruction riders.
//! - CR 616.1 + CR 616.1b + CR 616.1f: replacement ordering (controller redirect
//!   before unrestricted; affected player orders non-commuting replacements).
//! - CR 611.3a + CR 613.1f: vigilance static grant ("Artifact creatures you control have
//!   vigilance") applies to Vraska's Sculpture Treasure but NOT to replaced
//!   noncreature Treasure/Clue/Food tokens.
//! - CR 707.2: copying an object acquires its copiable values; under CR 614.6
//!   those copied characteristics are discarded when replaced by predefined
//!   tokens.

use engine::game::combat::AttackTarget;
use engine::game::game_object::GameObject;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// Verbatim Oracle text (MTGJSON 5.3.0+20261217).
const VRASKA_SOUL_OF_STONE: &str = "Artifact creatures you control have vigilance.\nWhenever you cast a noncreature spell, create a 1/1 colorless Sculpture Treasure artifact creature token with \"{T}, Sacrifice this token: Add one mana of any color.\"";
const ACADEMY_MANUFACTOR: &str =
    "If you would create a Clue, Food, or Treasure token, instead create one of each.";
const DIVINE_VISITATION: &str = "If one or more creature tokens would be created under your control, that many 4/4 white Angel creature tokens with flying and vigilance are created instead.";
const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";
const XORN: &str = "If you would create one or more Treasure tokens, instead create those tokens plus an additional Treasure token.";
const CHATTERFANG: &str = "Forestwalk (This creature can't be blocked as long as defending player controls a Forest.)\nIf one or more tokens would be created under your control, those tokens plus that many 1/1 green Squirrel creature tokens are created instead.\n{B}, Sacrifice X Squirrels: Target creature gets +X/-X until end of turn.";
const CRAFTY_CUTPURSE: &str = "Flash\nWhen this creature enters, each token that would be created under an opponent's control this turn is created under your control instead.";
const AN_OFFER_YOU_CANT_REFUSE: &str = "Counter target noncreature spell. Its controller creates two Treasure tokens. (They're artifacts with \"{T}, Sacrifice this token: Add one mana of any color.\")";
const CACKLING_COUNTERPART: &str = "Create a token that's a copy of target creature you control.\nFlashback {5}{U}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const GOLDHOUND: &str = "First strike\nMenace (This creature can't be blocked except by two or more creatures.)\n{T}, Sacrifice this creature: Add one mana of any color.";
const LITTJARA_MIRRORLAKE: &str = "This land enters tapped.\n{T}: Add {U}.\n{2}{G}{G}{U}, {T}, Sacrifice this land: Create a token that's a copy of target creature you control, except it enters with an additional +1/+1 counter on it. Activate only as a sorcery.";
const LONG_BODIED_GREY_DOG: &str = "Flash\nReach\nWhen this creature enters, create a tapped Treasure token. (It's an artifact with \"{T}, Sacrifice this token: Add one mana of any color.\")";
const STRIKE_IT_RICH: &str = "Create a Treasure token. (It's an artifact with \"{T}, Sacrifice this token: Add one mana of any color.\")\nFlashback {2}{R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const FLAMERUSH_RIDER: &str = "Whenever this creature attacks, create a token that's a copy of another target attacking creature and that's tapped and attacking. Exile the token at end of combat.\nDash {2}{R}{R} (You may cast this spell for its dash cost. If you do, it gains haste, and it's returned from the battlefield to its owner's hand at the beginning of the next end step.)";
const MARCH_OF_THE_MACHINES: &str = "Each noncreature artifact is an artifact creature with power and toughness each equal to its mana value. (Equipment that's a creature can't equip a creature.)";
const GLORIOUS_ANTHEM: &str = "Creatures you control get +1/+1.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

fn add_vraska(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Vraska, Soul of Stone", 3, 3, VRASKA_SOUL_OF_STONE)
        .as_legendary()
        .with_subtypes(vec!["Gorgon", "Wizard"])
        .id()
}

fn add_manufactor(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Academy Manufactor", 1, 3, ACADEMY_MANUFACTOR)
        .as_artifact_creature()
        .id()
}

fn add_zero_bolt(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn battlefield_tokens(runner: &GameRunner, controller: PlayerId) -> Vec<&GameObject> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|obj| obj.is_token && obj.controller == controller)
        .collect()
}

fn count_subtype(tokens: &[&GameObject], subtype: &str) -> usize {
    tokens
        .iter()
        .filter(|obj| {
            obj.card_types
                .subtypes
                .iter()
                .any(|s| s.eq_ignore_ascii_case(subtype))
        })
        .count()
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "expected empty stack, got {} entries",
        runner.state().stack.len()
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority boundary, got {:?}",
        runner.state().waiting_for
    );
}

fn assert_predefined_noncreature_artifact_token(token: &GameObject, expected_subtype: &str) {
    assert_eq!(
        token.card_types.core_types,
        vec![CoreType::Artifact],
        "CR 614.6 + CR 111.10: {expected_subtype} must be a noncreature artifact, got {:?}",
        token.card_types.core_types
    );
    assert_eq!(
        token.card_types.subtypes,
        vec![expected_subtype.to_string()],
        "CR 111.10: {expected_subtype} must have only its predefined subtype"
    );
    assert_eq!(token.name, format!("{expected_subtype} Token"), "CR 111.4");
    assert_eq!(token.power(Reader::Outside), None);
    assert_eq!(token.toughness(Reader::Outside), None);
    assert!(
        !token.has_keyword(&Keyword::Vigilance),
        "CR 611.3a + CR 613.1f: noncreature {expected_subtype} must not get vigilance from Vraska"
    );
    assert!(
        token
            .abilities
            .iter()
            .any(|ability| ability.kind == AbilityKind::Activated),
        "CR 111.10a/b/f: predefined {expected_subtype} must carry its intrinsic activated ability"
    );
}

fn choose_order_and_settle(runner: &mut GameRunner, expected_sources: [&str; 2], first: &str) {
    let WaitingFor::ReplacementChoice {
        player,
        kind,
        candidates,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "CR 616.1: expected ReplacementChoice::Order for {expected_sources:?}, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "CR 616.1: affected player P0 chooses order");
    assert_eq!(kind, ReplacementChoiceKind::Order);
    assert_eq!(candidates.len(), 2, "offered candidates: {candidates:?}");
    for expected in expected_sources {
        assert!(
            candidates.iter().any(|c| c.source_name == expected),
            "expected candidate {expected} in {candidates:?}"
        );
    }
    let index = candidates
        .iter()
        .position(|c| c.source_name == first)
        .unwrap_or_else(|| panic!("{first} must be offered in {candidates:?}"));
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("choose replacement order");
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        runner.advance_until_stack_empty();
    }
}

// ---------------------------------------------------------------------------
// VM-1: Vraska, Soul of Stone + Academy Manufactor (and siblings)
// ---------------------------------------------------------------------------

/// VM-1a (CR 614.1a + CR 614.6 + CR 111.10a/b/f + CR 611.3a + CR 613.1f): Vraska's
/// noncreature-spell trigger creating a 1/1 Sculpture Treasure artifact
/// creature token is fully replaced by Academy Manufactor with 1 predefined
/// Clue, 1 predefined Food, and 1 predefined Treasure — none is a creature,
/// none has P/T or `Sculpture`, none receives vigilance from Vraska's static,
/// and all three carry their CR 111.10 activated abilities.
#[test]
fn vraska_sculpture_treasure_replaced_by_noncreature_clue_food_treasure() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_vraska(&mut scenario, P0);
    add_manufactor(&mut scenario, P0);
    let bolt = add_zero_bolt(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(P1).resolve();
    assert_settled(&runner);

    let tokens = battlefield_tokens(&runner, P0);
    assert_eq!(
        tokens.len(),
        3,
        "CR 614.1a: Manufactor replaces Sculpture Treasure with 1 Clue, 1 Food, 1 Treasure"
    );
    assert_eq!(count_subtype(&tokens, "Clue"), 1);
    assert_eq!(count_subtype(&tokens, "Food"), 1);
    assert_eq!(count_subtype(&tokens, "Treasure"), 1);
    assert_eq!(
        count_subtype(&tokens, "Sculpture"),
        0,
        "CR 614.6: Sculpture subtype must not survive Manufactor replacement"
    );
    for expected in ["Clue", "Food", "Treasure"] {
        let token = tokens
            .iter()
            .copied()
            .find(|obj| {
                obj.card_types
                    .subtypes
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(expected))
            })
            .unwrap_or_else(|| panic!("missing {expected} token"));
        assert_predefined_noncreature_artifact_token(token, expected);
    }
}

/// VM-1b (Positive reach-guard for VM-1a; CR 611.3a + CR 613.1f): Vraska WITHOUT Academy
/// Manufactor creates a 1/1 Sculpture Treasure artifact creature token that
/// receives vigilance from Vraska's static ability.
#[test]
fn vraska_alone_creates_1_1_sculpture_treasure_creature_with_vigilance() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_vraska(&mut scenario, P0);
    let bolt = add_zero_bolt(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(P1).resolve();
    assert_settled(&runner);

    let tokens = battlefield_tokens(&runner, P0);
    assert_eq!(tokens.len(), 1, "Vraska creates 1 Sculpture Treasure token");
    let token = tokens[0];
    assert!(token.card_types.core_types.contains(&CoreType::Artifact));
    assert!(token.card_types.core_types.contains(&CoreType::Creature));
    assert!(token
        .card_types
        .subtypes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("Sculpture")));
    assert!(token
        .card_types
        .subtypes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("Treasure")));
    assert_eq!(token.power(Reader::Outside), Some(1));
    assert_eq!(token.toughness(Reader::Outside), Some(1));
    assert!(
        token.has_keyword(&Keyword::Vigilance),
        "CR 611.3a + CR 613.1f: Vraska's static grants vigilance to artifact creatures you control"
    );
}

/// VM-1c (Opponent-scope hostile; CR 109.5 + CR 614.1a): P0's Academy
/// Manufactor does not replace P1's Vraska Sculpture Treasure.
#[test]
fn opponents_manufactor_does_not_replace_vraska_sculpture_treasure() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_manufactor(&mut scenario, P0);
    add_vraska(&mut scenario, P1);
    let bolt = add_zero_bolt(&mut scenario, P1);
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("pass priority to P1");
    runner.cast(bolt).target_player(P0).resolve();
    assert_settled(&runner);

    assert!(battlefield_tokens(&runner, P0).is_empty());
    let p1_tokens = battlefield_tokens(&runner, P1);
    assert_eq!(p1_tokens.len(), 1);
    assert!(p1_tokens[0]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert!(p1_tokens[0]
        .card_types
        .subtypes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("Sculpture")));
    assert!(p1_tokens[0].has_keyword(&Keyword::Vigilance));
}

/// VM-1d (Appender contrast sibling; CR 614.1a): Xorn ("those tokens plus an
/// additional Treasure token") preserves Vraska's 1/1 Sculpture Treasure
/// creature with vigilance AND appends 1 noncreature Treasure token.
#[test]
fn vraska_with_xorn_preserves_sculpture_treasure_and_appends_treasure() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_vraska(&mut scenario, P0);
    scenario.add_creature_from_oracle(P0, "Xorn", 3, 2, XORN);
    let bolt = add_zero_bolt(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(P1).resolve();
    assert_settled(&runner);

    let tokens = battlefield_tokens(&runner, P0);
    assert_eq!(
        tokens.len(),
        2,
        "Xorn keeps Sculpture Treasure + adds 1 Treasure"
    );
    let creatures: Vec<_> = tokens
        .iter()
        .copied()
        .filter(|obj| obj.card_types.core_types.contains(&CoreType::Creature))
        .collect();
    let noncreatures: Vec<_> = tokens
        .iter()
        .copied()
        .filter(|obj| !obj.card_types.core_types.contains(&CoreType::Creature))
        .collect();
    assert_eq!(creatures.len(), 1);
    assert!(creatures[0]
        .card_types
        .subtypes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("Sculpture")));
    assert!(creatures[0].has_keyword(&Keyword::Vigilance));
    assert_eq!(noncreatures.len(), 1);
    assert_predefined_noncreature_artifact_token(noncreatures[0], "Treasure");
}

/// VM-1e (CR 111.2 + CR 616.1b + CR 614.6): Crafty Cutpurse redirects the two
/// Treasures from An Offer You Can't Refuse (countering P1's spell) to P0 at
/// `EntryController` step (CR 616.1b), after which P0's Academy Manufactor
/// replaces them with 2 Clues, 2 Foods, and 2 Treasures all owned and
/// controlled by P0. Without Crafty Cutpurse, P1 creates 2 plain Treasures
/// unaffected by P0's Manufactor.
#[test]
fn crafty_cutpurse_redirect_feeds_academy_manufactor_with_owner_controller_invariant() {
    for with_cutpurse in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_manufactor(&mut scenario, P0);
        let cutpurse = with_cutpurse.then(|| {
            scenario
                .add_creature_to_hand(P0, "Crafty Cutpurse", 2, 2)
                .with_mana_cost(ManaCost::zero())
                .from_oracle_text_with_keywords(&["Flash"], CRAFTY_CUTPURSE)
                .id()
        });
        let offer = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "An Offer You Can't Refuse",
                true,
                AN_OFFER_YOU_CANT_REFUSE,
            )
            .with_mana_cost(ManaCost::zero())
            .id();
        let p1_bolt = add_zero_bolt(&mut scenario, P1);
        let mut runner = scenario.build();

        if let Some(cutpurse_id) = cutpurse {
            runner.cast(cutpurse_id).resolve();
            if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                && !runner.state().stack.is_empty()
            {
                runner.advance_until_stack_empty();
            }
            assert_settled(&runner);
        }

        // P0 passes priority so P1 casts an instant; P1 commits and passes back.
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority to P1");
        runner.cast(p1_bolt).target_player(P0).commit();
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes priority to P0 with Bolt on stack");

        runner.cast(offer).target_objects(&[p1_bolt]).resolve();
        assert_settled(&runner);

        if with_cutpurse {
            let p0_tokens = battlefield_tokens(&runner, P0);
            assert_eq!(p0_tokens.len(), 6, "2 Clues + 2 Foods + 2 Treasures for P0");
            assert_eq!(count_subtype(&p0_tokens, "Clue"), 2);
            assert_eq!(count_subtype(&p0_tokens, "Food"), 2);
            assert_eq!(count_subtype(&p0_tokens, "Treasure"), 2);
            for token in &p0_tokens {
                assert_eq!(
                    token.owner, P0,
                    "CR 111.2: redirected tokens are owned by P0"
                );
                assert_eq!(
                    token.controller, P0,
                    "CR 111.2: redirected tokens are controlled by P0"
                );
            }
            assert!(battlefield_tokens(&runner, P1).is_empty());
        } else {
            assert!(battlefield_tokens(&runner, P0).is_empty());
            let p1_tokens = battlefield_tokens(&runner, P1);
            assert_eq!(
                p1_tokens.len(),
                2,
                "P1 gets 2 plain Treasures without Cutpurse"
            );
            assert_eq!(count_subtype(&p1_tokens, "Treasure"), 2);
            assert_eq!(count_subtype(&p1_tokens, "Clue"), 0);
            assert_eq!(count_subtype(&p1_tokens, "Food"), 0);
        }
    }
}

// ---------------------------------------------------------------------------
// VM-2: Copy-token full replacement (Goldhound vs Grizzly Bears reach-guard)
// ---------------------------------------------------------------------------

/// VM-2 (CR 614.6 + CR 707.2 + CR 111.10a/b/f): Copying Goldhound (1/1
/// Treasure Dog artifact creature with first strike and menace) via Cackling
/// Counterpart while controlling Academy Manufactor clears the copy body and
/// creates 1 predefined Clue, 1 predefined Food, and 1 predefined Treasure.
/// Positive reach-guard: copying Grizzly Bears (no Clue/Food/Treasure subtype)
/// still creates a 2/2 Grizzly Bears creature token.
#[test]
fn copy_token_of_goldhound_replaced_by_predefined_clue_food_treasure() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_manufactor(&mut scenario, P0);
    let goldhound = scenario
        .add_creature(P0, "Goldhound", 1, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Treasure", "Dog"])
        .from_oracle_text_with_keywords(&["First strike", "Menace"], GOLDHOUND)
        .id();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let copy_goldhound = scenario
        .add_spell_to_hand_from_oracle(P0, "Cackling Counterpart", true, CACKLING_COUNTERPART)
        .with_mana_cost(ManaCost::zero())
        .id();
    let copy_bears = scenario
        .add_spell_to_hand_from_oracle(P0, "Cackling Counterpart", true, CACKLING_COUNTERPART)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(copy_goldhound)
        .target_objects(&[goldhound])
        .resolve();
    assert_settled(&runner);

    let tokens = battlefield_tokens(&runner, P0);
    assert_eq!(tokens.len(), 3);
    assert_eq!(count_subtype(&tokens, "Clue"), 1);
    assert_eq!(count_subtype(&tokens, "Food"), 1);
    assert_eq!(count_subtype(&tokens, "Treasure"), 1);
    for token in &tokens {
        assert_ne!(token.name, "Goldhound");
        assert!(!token.card_types.subtypes.iter().any(|s| s == "Dog"));
        assert!(!token.has_keyword(&Keyword::FirstStrike));
        assert!(!token.has_keyword(&Keyword::Menace));
        assert_eq!(token.card_types.core_types, vec![CoreType::Artifact]);
        assert_eq!(token.power(Reader::Outside), None);
        assert_eq!(token.toughness(Reader::Outside), None);
    }

    // Positive reach-guard: non-matching creature copy still produces a normal copy.
    runner.cast(copy_bears).target_objects(&[bears]).resolve();
    assert_settled(&runner);

    let all_tokens = battlefield_tokens(&runner, P0);
    assert_eq!(all_tokens.len(), 4);
    let bear_tokens: Vec<_> = all_tokens
        .iter()
        .copied()
        .filter(|obj| obj.name == "Grizzly Bears")
        .collect();
    assert_eq!(bear_tokens.len(), 1);
    assert_eq!(bear_tokens[0].power(Reader::Outside), Some(2));
    assert_eq!(bear_tokens[0].toughness(Reader::Outside), Some(2));
}

/// VM-2b (CR 614.6 + CR 122.6a + CR 109.3): activating printed
/// Littjara Mirrorlake on Goldhound while controlling Academy Manufactor
/// replaces the Treasure copy token with 1 Clue, 1 Food, and 1 Treasure.
/// Mirrorlake's "except it enters with an additional +1/+1 counter on it" is
/// part of the creating instruction (not the copied creature's
/// characteristics), so each replaced token enters with exactly one +1/+1
/// counter.
#[test]
fn littjara_mirrorlake_copy_replaced_by_manufactor_keeps_entry_counter() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_manufactor(&mut scenario, P0);
    let goldhound = scenario
        .add_creature(P0, "Goldhound", 1, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Treasure", "Dog"])
        .from_oracle_text_with_keywords(&["First strike", "Menace"], GOLDHOUND)
        .id();
    let mirrorlake = scenario
        .add_land_from_oracle(P0, "Littjara Mirrorlake", LITTJARA_MIRRORLAKE)
        .id();
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Green,
            ManaType::Green,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    let copy_ability = runner.state().objects[&mirrorlake]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::CopyTokenOf { .. }))
        .expect("Littjara Mirrorlake's printed copy ability");
    runner
        .activate(mirrorlake, copy_ability)
        .target_object(goldhound)
        .resolve();
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&mirrorlake].zone,
        Zone::Graveyard,
        "reach-guard: Mirrorlake was sacrificed to activate its copy ability"
    );
    assert_eq!(
        runner.state().objects[&goldhound].zone,
        Zone::Battlefield,
        "reach-guard: the copied Goldhound remains on the battlefield"
    );

    let tokens = battlefield_tokens(&runner, P0);
    assert_eq!(
        tokens.len(),
        3,
        "CR 614.1a: Manufactor replaces the Mirrorlake copy with 1 Clue, 1 Food, and 1 Treasure"
    );
    assert_eq!(count_subtype(&tokens, "Clue"), 1);
    assert_eq!(count_subtype(&tokens, "Food"), 1);
    assert_eq!(count_subtype(&tokens, "Treasure"), 1);
    for token in &tokens {
        assert_eq!(
            token
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1,
            "CR 614.6 + CR 122.6a: {} must enter with exactly one +1/+1 counter",
            token.name
        );
    }
}

// ---------------------------------------------------------------------------
// VM-3: Creating-instruction riders (tapped, attacking, CR 506.3a, end-of-combat exile)
// ---------------------------------------------------------------------------

/// VM-3a (CR 614.6 + CR 110.5b): Long-Bodied Grey Dog ("create a tapped
/// Treasure token") + Academy Manufactor causes all 3 replaced tokens (Clue,
/// Food, Treasure) to enter tapped; Strike It Rich (untapped Treasure) leaves
/// all 3 untapped.
#[test]
fn manufactor_preserves_tapped_entry_from_long_bodied_grey_dog() {
    for (use_tapped_source, expected_tapped) in [(true, true), (false, false)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_manufactor(&mut scenario, P0);
        let spell = if use_tapped_source {
            scenario
                .add_creature_to_hand(P0, "Long-Bodied Grey Dog", 2, 2)
                .with_mana_cost(ManaCost::zero())
                .from_oracle_text_with_keywords(&["Flash", "Reach"], LONG_BODIED_GREY_DOG)
                .id()
        } else {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Strike It Rich", false, STRIKE_IT_RICH)
                .with_mana_cost(ManaCost::zero())
                .id()
        };
        let mut runner = scenario.build();

        runner.cast(spell).resolve();
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && !runner.state().stack.is_empty()
        {
            runner.advance_until_stack_empty();
        }
        assert_settled(&runner);

        let tokens = battlefield_tokens(&runner, P0);
        assert_eq!(tokens.len(), 3);
        assert_eq!(count_subtype(&tokens, "Clue"), 1);
        assert_eq!(count_subtype(&tokens, "Food"), 1);
        assert_eq!(count_subtype(&tokens, "Treasure"), 1);
        for token in &tokens {
            assert_eq!(
                token.tapped, expected_tapped,
                "CR 614.6: {} token tapped state mismatch",
                token.name
            );
        }
    }
}

/// VM-3b (CR 614.6 + CR 506.3a + CR 508.4 + CR 603.7): Flamerush Rider copying
/// attacking Goldhound while controlling Academy Manufactor creates 1 Clue, 1
/// Food, and 1 Treasure that enter tapped and are all exiled at end of combat.
/// - Without animation (CR 506.3a): none of the 3 noncreature artifacts enters
///   attacking.
/// - With March of the Machines + Glorious Anthem (CR 508.4): all 3 enter as
///   animated 1/1 artifact creatures tapped AND attacking P1, and are still
///   exiled at end of combat.
#[test]
fn flamerush_rider_copying_goldhound_with_manufactor_respects_cr_506_3a_and_exiles_at_end_of_combat(
) {
    for animated in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_manufactor(&mut scenario, P0);
        if animated {
            scenario.add_enchantment_from_oracle(
                P0,
                "March of the Machines",
                MARCH_OF_THE_MACHINES,
            );
            scenario.add_enchantment_from_oracle(P0, "Glorious Anthem", GLORIOUS_ANTHEM);
        }
        let rider = scenario
            .add_creature(P0, "Flamerush Rider", 3, 3)
            .from_oracle_text_with_keywords(&["Dash"], FLAMERUSH_RIDER)
            .id();
        let goldhound = scenario
            .add_creature(P0, "Goldhound", 1, 1)
            .as_artifact_creature()
            .with_subtypes(vec!["Treasure", "Dog"])
            .from_oracle_text_with_keywords(&["First strike", "Menace"], GOLDHOUND)
            .id();
        // Second non-Treasure attacking creature (real printed card: Grizzly Bears,
        // 2/2 Bear, no Oracle text) so Flamerush Rider's "another target attacking
        // creature" trigger has 2 legal targets and pauses on TriggerTargetSelection
        // rather than auto-selecting a sole target.
        let grizzly_bears = scenario
            .add_creature(P0, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .id();
        let mut runner = scenario.build();

        runner.advance_to_combat();
        runner
            .declare_attackers(&[
                (rider, AttackTarget::Player(P1)),
                (goldhound, AttackTarget::Player(P1)),
                (grizzly_bears, AttackTarget::Player(P1)),
            ])
            .expect("declare Flamerush Rider, Goldhound, and Grizzly Bears attacking P1");

        let mut selected_target = false;
        for _ in 0..40 {
            match runner.state().waiting_for.clone() {
                WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                    let legal = &target_slots[0].legal_targets;
                    assert!(
                        legal.contains(&TargetRef::Object(goldhound)),
                        "Goldhound must be a legal target for Flamerush Rider; legal={legal:?}"
                    );
                    assert!(
                        legal.contains(&TargetRef::Object(grizzly_bears)),
                        "Grizzly Bears must be a legal target for Flamerush Rider; legal={legal:?}"
                    );
                    assert!(
                        !legal.contains(&TargetRef::Object(rider)),
                        "Flamerush Rider must not be a legal target for 'another' attacking creature; legal={legal:?}"
                    );
                    selected_target = true;
                    runner
                        .act(GameAction::SelectTargets {
                            targets: vec![TargetRef::Object(goldhound)],
                        })
                        .expect("target Goldhound");
                }
                WaitingFor::Priority { .. } => {
                    if runner.state().stack.is_empty() {
                        break;
                    }
                    runner.act(GameAction::PassPriority).expect("pass priority");
                }
                WaitingFor::OrderTriggers { triggers, .. } => {
                    runner
                        .act(GameAction::OrderTriggers {
                            order: (0..triggers.len()).collect(),
                        })
                        .expect("order triggers");
                }
                other => panic!("unexpected wait during Flamerush Rider trigger: {other:?}"),
            }
        }
        assert!(
            selected_target,
            "Flamerush Rider trigger must select Goldhound"
        );
        assert_settled(&runner);

        let token_ids: Vec<ObjectId> = battlefield_tokens(&runner, P0)
            .iter()
            .map(|obj| obj.id)
            .collect();
        let tokens = battlefield_tokens(&runner, P0);
        assert_eq!(
            tokens.len(),
            3,
            "animated={animated}: reach guard — 1 Clue, 1 Food, 1 Treasure before EndCombat exile"
        );
        assert_eq!(count_subtype(&tokens, "Clue"), 1);
        assert_eq!(count_subtype(&tokens, "Food"), 1);
        assert_eq!(count_subtype(&tokens, "Treasure"), 1);

        let attackers: Vec<ObjectId> = runner
            .state()
            .combat
            .as_ref()
            .expect("combat active")
            .attackers
            .iter()
            .map(|a| a.object_id)
            .collect();
        for token in &tokens {
            assert_ne!(token.name, "Goldhound");
            assert_ne!(token.name, "Grizzly Bears");
            assert!(token.tapped, "CR 614.6: {} must enter tapped", token.name);
            if animated {
                assert!(
                    attackers.contains(&token.id),
                    "CR 508.4 + CR 614.6: animated {} must enter attacking P1",
                    token.name
                );
            } else {
                assert!(
                    !attackers.contains(&token.id),
                    "CR 506.3a: noncreature {} must NOT enter attacking",
                    token.name
                );
            }
        }

        // Advance through combat damage and EndCombat to verify delayed exile.
        let mut events = runner.combat_damage().events().to_vec();
        assert_eq!(runner.state().phase, Phase::EndCombat);
        for _ in 0..40 {
            match runner.state().waiting_for.clone() {
                WaitingFor::Priority { .. } => {
                    if runner.state().stack.is_empty()
                        && runner.state().phase == Phase::PostCombatMain
                    {
                        break;
                    }
                    events.extend(
                        runner
                            .act(GameAction::PassPriority)
                            .expect("pass through end-of-combat exile")
                            .events,
                    );
                }
                WaitingFor::OrderTriggers { triggers, .. } => {
                    events.extend(
                        runner
                            .act(GameAction::OrderTriggers {
                                order: (0..triggers.len()).collect(),
                            })
                            .expect("order end-of-combat triggers")
                            .events,
                    );
                }
                other => panic!("unexpected wait advancing through EndCombat: {other:?}"),
            }
        }
        assert_eq!(runner.state().phase, Phase::PostCombatMain);
        for id in &token_ids {
            assert!(
                events.iter().any(|ev| matches!(
                    ev,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Battlefield),
                        to: Zone::Exile,
                        ..
                    } if object_id == id
                )),
                "CR 603.7 + CR 614.6: animated={animated}: token {id:?} must be exiled at end of combat"
            );
        }
        assert!(
            battlefield_tokens(&runner, P0).is_empty(),
            "all three replaced tokens must be gone after EndCombat exile"
        );
        assert_eq!(
            runner.state().objects[&goldhound].zone,
            Zone::Battlefield,
            "exiling the replaced tokens must leave Goldhound on the battlefield"
        );
        assert_eq!(
            runner.state().objects[&grizzly_bears].zone,
            Zone::Battlefield,
            "exiling the replaced tokens must leave Grizzly Bears on the battlefield"
        );
    }
}

// ---------------------------------------------------------------------------
// VM-5: Two Academy Manufactors on Vraska (3 / 3 / 3 without ordering prompt)
// ---------------------------------------------------------------------------

/// VM-5 (CR 614.5 + CR 616.1f; Academy Manufactor ruling): Controlling two
/// Academy Manufactors when Vraska creates 1 Sculpture Treasure produces 3
/// Clues, 3 Foods, and 3 Treasures (9 noncreature artifacts, 0 creatures, 0
/// Sculpture, 0 vigilance) with no redundant CR 616.1 ordering prompt.
#[test]
fn two_manufactors_on_vraska_create_three_of_each_noncreature_without_order_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_vraska(&mut scenario, P0);
    add_manufactor(&mut scenario, P0);
    add_manufactor(&mut scenario, P0);
    let bolt = add_zero_bolt(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(P1).resolve();
    assert_settled(&runner);

    let tokens = battlefield_tokens(&runner, P0);
    assert_eq!(
        tokens.len(),
        9,
        "two Manufactors yield 3 Clues, 3 Foods, 3 Treasures"
    );
    assert_eq!(count_subtype(&tokens, "Clue"), 3);
    assert_eq!(count_subtype(&tokens, "Food"), 3);
    assert_eq!(count_subtype(&tokens, "Treasure"), 3);
    assert_eq!(count_subtype(&tokens, "Sculpture"), 0);
    for token in &tokens {
        assert_eq!(token.card_types.core_types, vec![CoreType::Artifact]);
        assert_eq!(token.power(Reader::Outside), None);
        assert_eq!(token.toughness(Reader::Outside), None);
        assert!(!token.has_keyword(&Keyword::Vigilance));
    }
}

// ---------------------------------------------------------------------------
// VM-6: Vraska + Academy Manufactor + Divine Visitation (CR 616.1 ordering)
// ---------------------------------------------------------------------------

/// VM-6 (CR 616.1 + CR 616.1f + CR 614.6): Both Academy Manufactor and Divine
/// Visitation apply to Vraska's 1/1 Sculpture Treasure artifact creature, and
/// they are mutually exclusive — order is material and MUST prompt P0:
/// - Manufactor first: 1 Clue, 1 Food, 1 Treasure (noncreature; Divine
///   Visitation no longer applies per CR 616.1f).
/// - Divine Visitation first: 1 4/4 white Angel with flying and vigilance
///   (non-Treasure; Academy Manufactor no longer applies per CR 616.1f).
#[test]
fn vraska_manufactor_and_divine_visitation_order_is_material() {
    for first in ["Academy Manufactor", "Divine Visitation"] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_vraska(&mut scenario, P0);
        add_manufactor(&mut scenario, P0);
        scenario.add_enchantment_from_oracle(P0, "Divine Visitation", DIVINE_VISITATION);
        let bolt = add_zero_bolt(&mut scenario, P0);
        let mut runner = scenario.build();

        runner.cast(bolt).target_player(P1).resolve();
        choose_order_and_settle(
            &mut runner,
            ["Academy Manufactor", "Divine Visitation"],
            first,
        );
        assert_settled(&runner);

        let tokens = battlefield_tokens(&runner, P0);
        if first == "Academy Manufactor" {
            assert_eq!(
                tokens.len(),
                3,
                "CR 616.1f: Manufactor first yields 3 noncreature tokens (0 Angels)"
            );
            assert_eq!(count_subtype(&tokens, "Clue"), 1);
            assert_eq!(count_subtype(&tokens, "Food"), 1);
            assert_eq!(count_subtype(&tokens, "Treasure"), 1);
            assert_eq!(count_subtype(&tokens, "Angel"), 0);
            for token in &tokens {
                assert_eq!(token.card_types.core_types, vec![CoreType::Artifact]);
            }
        } else {
            assert_eq!(
                tokens.len(),
                1,
                "CR 616.1f: Divine Visitation first yields 1 Angel (0 Clues/Foods/Treasures)"
            );
            assert_eq!(count_subtype(&tokens, "Angel"), 1);
            assert_eq!(count_subtype(&tokens, "Clue"), 0);
            assert_eq!(count_subtype(&tokens, "Food"), 0);
            assert_eq!(count_subtype(&tokens, "Treasure"), 0);
            assert_eq!(tokens[0].power(Reader::Outside), Some(4));
            assert_eq!(tokens[0].toughness(Reader::Outside), Some(4));
            assert!(tokens[0].has_keyword(&Keyword::Flying));
            assert!(tokens[0].has_keyword(&Keyword::Vigilance));
        }
    }
}

// ---------------------------------------------------------------------------
// VM-7: Vraska + Academy Manufactor + Doubling Season / Xorn / Chatterfang
// ---------------------------------------------------------------------------

/// VM-7 (CR 616.1 + CR 616.1f + CR 614.5 + CR 614.6):
/// - Doubling Season + Manufactor commutes on Vraska -> 2/2/2 noncreature, no prompt.
/// - Xorn + Manufactor prompts P0: Xorn first -> 2/2/2 noncreature; Manufactor
///   first -> 1 Clue, 1 Food, 2 Treasures (all noncreature, 0 Sculpture).
/// - Chatterfang + Manufactor prompts P0: Manufactor first -> 1/1/1 + 3
///   Squirrels; Chatterfang first -> 1/1/1 + 1 Squirrel (0 Sculpture/vigilance
///   in both orders).
#[test]
fn vraska_manufactor_composes_with_doubling_season_xorn_and_chatterfang() {
    // (a) Doubling Season: commutes, no prompt.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_vraska(&mut scenario, P0);
        add_manufactor(&mut scenario, P0);
        scenario.add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON);
        let bolt = add_zero_bolt(&mut scenario, P0);
        let mut runner = scenario.build();

        runner.cast(bolt).target_player(P1).resolve();
        assert_settled(&runner);

        let tokens = battlefield_tokens(&runner, P0);
        assert_eq!(tokens.len(), 6);
        assert_eq!(count_subtype(&tokens, "Clue"), 2);
        assert_eq!(count_subtype(&tokens, "Food"), 2);
        assert_eq!(count_subtype(&tokens, "Treasure"), 2);
        assert_eq!(count_subtype(&tokens, "Sculpture"), 0);
        for token in &tokens {
            assert_eq!(token.card_types.core_types, vec![CoreType::Artifact]);
            assert!(!token.has_keyword(&Keyword::Vigilance));
        }
    }

    // (b) Xorn: non-commuting order prompt.
    for (first, clues, foods, treasures) in [("Xorn", 2, 2, 2), ("Academy Manufactor", 1, 1, 2)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_vraska(&mut scenario, P0);
        add_manufactor(&mut scenario, P0);
        scenario.add_creature_from_oracle(P0, "Xorn", 3, 2, XORN);
        let bolt = add_zero_bolt(&mut scenario, P0);
        let mut runner = scenario.build();

        runner.cast(bolt).target_player(P1).resolve();
        choose_order_and_settle(&mut runner, ["Academy Manufactor", "Xorn"], first);
        assert_settled(&runner);

        let tokens = battlefield_tokens(&runner, P0);
        assert_eq!(tokens.len(), clues + foods + treasures);
        assert_eq!(count_subtype(&tokens, "Clue"), clues);
        assert_eq!(count_subtype(&tokens, "Food"), foods);
        assert_eq!(count_subtype(&tokens, "Treasure"), treasures);
        assert_eq!(count_subtype(&tokens, "Sculpture"), 0);
        for token in &tokens {
            assert_eq!(token.card_types.core_types, vec![CoreType::Artifact]);
            assert!(!token.has_keyword(&Keyword::Vigilance));
        }
    }

    // (c) Chatterfang: non-commuting order prompt.
    for (first, squirrels) in [
        ("Academy Manufactor", 3),
        ("Chatterfang, Squirrel General", 1),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        add_vraska(&mut scenario, P0);
        add_manufactor(&mut scenario, P0);
        scenario.add_creature_from_oracle(P0, "Chatterfang, Squirrel General", 3, 3, CHATTERFANG);
        let bolt = add_zero_bolt(&mut scenario, P0);
        let mut runner = scenario.build();

        runner.cast(bolt).target_player(P1).resolve();
        choose_order_and_settle(
            &mut runner,
            ["Academy Manufactor", "Chatterfang, Squirrel General"],
            first,
        );
        assert_settled(&runner);

        let tokens = battlefield_tokens(&runner, P0);
        assert_eq!(tokens.len(), 3 + squirrels);
        assert_eq!(count_subtype(&tokens, "Clue"), 1);
        assert_eq!(count_subtype(&tokens, "Food"), 1);
        assert_eq!(count_subtype(&tokens, "Treasure"), 1);
        assert_eq!(count_subtype(&tokens, "Squirrel"), squirrels);
        assert_eq!(count_subtype(&tokens, "Sculpture"), 0);
        for token in &tokens {
            assert!(
                !token.has_keyword(&Keyword::Vigilance),
                "neither replaced noncreature artifacts nor non-artifact Squirrels get Vraska vigilance"
            );
        }
    }
}
