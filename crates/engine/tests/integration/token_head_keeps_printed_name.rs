//! A token-creating instruction names its token with the text it prints before
//! the noun `token`, and that text survives self-reference normalization even
//! when it contains the creating card's own name or a shortened form of it.
//!
//! CR references (verified against docs/MagicCompRules.txt):
//!   - CR 111.4: a spell or ability that creates a token sets both its name and
//!     its subtype(s).
//!   - CR 201.5 / CR 201.5c: text refers to the object it's on by its name,
//!     or by a shortened name used in that manner. "Stangg Twin" holds
//!     Stangg's full name, and "Icingdeath, Frost Tongue" and "Tamiyo's
//!     Notebook" hold shortened names, but each names its token, so none
//!     refers to the creating card.
//!   - CR 603.6a: an enters-the-battlefield ability triggers when its permanent
//!     enters.
//!   - CR 700.4 + CR 603.10a: "dies" means put into a graveyard from the
//!     battlefield, and a dies trigger looks back in time.
//!   - CR 606.3: a loyalty ability is activated at sorcery timing, once per turn.
//!   - CR 111.7 / CR 704.5d: a token in a zone other than the battlefield ceases
//!     to exist.
//!   - CR 704.5j: the legend rule keys on name, which is why the token's name
//!     must be the printed one.

use engine::ai_support::legal_actions;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{AbilityCost, AbilityDefinition, Effect};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text (MTGJSON AtomicCards).
const STANGG: &str = "When Stangg enters, create Stangg Twin, a legendary 3/4 red and green \
     Human Warrior creature token. Exile that token when Stangg leaves the battlefield. \
     Sacrifice Stangg when that token leaves the battlefield.";

/// Verbatim Oracle text (MTGJSON AtomicCards).
const ICINGDEATH: &str = "Flying, vigilance\nWhen Icingdeath, Frost Tyrant dies, create \
     Icingdeath, Frost Tongue, a legendary white Equipment artifact token with \"Equipped \
     creature gets +2/+0,\" \"Whenever equipped creature attacks, tap target creature \
     defending player controls,\" and equip {2}.";

/// Verbatim Oracle text (MTGJSON AtomicCards).
const MURDER: &str = "Destroy target creature.";

/// Verbatim Oracle text (MTGJSON AtomicCards).
const TAMIYO: &str = "Compleated ({G/U/P} can be paid with {G}, {U}, or 2 life. If life was \
     paid, this planeswalker enters with two fewer loyalty counters.)\n[+1]: Tap up to one \
     target artifact or creature. It doesn't untap during its controller's next untap \
     step.\n[−X]: Exile target nonland permanent card with mana value X from your graveyard. \
     Create a token that's a copy of that card.\n[−7]: Create Tamiyo's Notebook, a legendary \
     colorless Book artifact token with \"Spells you cast cost {2} less to cast\" and \"{T}: \
     Draw a card.\"";

/// The tokens on the battlefield, as `(id, name)`.
fn battlefield_tokens(state: &GameState) -> Vec<(ObjectId, String)> {
    let mut tokens: Vec<(ObjectId, String)> = state
        .objects
        .values()
        .filter(|object| object.is_token && object.zone == Zone::Battlefield)
        .map(|object| (object.id, object.name.clone()))
        .collect();
    tokens.sort();
    tokens
}

/// Every `Effect::Unimplemented` description along an ability's `sub_ability`
/// chain.
fn unimplemented_in_chain(definition: &AbilityDefinition) -> Vec<String> {
    let mut found = Vec::new();
    let mut link = Some(definition);
    while let Some(current) = link {
        if let Effect::Unimplemented { name, description } = current.effect.as_ref() {
            found.push(format!("{name}: {description:?}"));
        }
        link = current.sub_ability.as_deref();
    }
    found
}

fn assert_resolved_at_priority(state: &GameState) {
    assert!(
        state.stack.is_empty(),
        "stack must be empty: {:?}",
        state.stack
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        state.waiting_for
    );
}

/// CR 111.4 + CR 603.6a: Stangg's ETB creates a token named "Stangg Twin" — the
/// card's full name inside the token's name is not a self-reference.
///
/// Only the creation event is asserted. The ability's "Exile that token when
/// Stangg leaves the battlefield" is lowered today as an immediate exile of the
/// created token (a tracked misparse), so the token leaves the battlefield in
/// the same resolution and ceases to exist (CR 111.7 / CR 704.5d).
#[test]
fn stangg_etb_creates_stangg_twin() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let stangg = scenario
        .add_creature_to_hand_from_oracle(P0, "Stangg", 3, 4, STANGG)
        .as_legendary()
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(stangg).resolve();

    let created: Vec<(&str, ObjectId)> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated {
                name, source_id, ..
            } => Some((name.as_str(), *source_id)),
            _ => None,
        })
        .collect();
    assert_eq!(
        created,
        vec![("Stangg Twin", stangg)],
        "Stangg's ETB must create exactly one token, named as printed"
    );
    assert_resolved_at_priority(outcome.state());
}

/// CR 700.4 + CR 603.10a + CR 111.4: Icingdeath's dies trigger creates the
/// legendary white Equipment "Icingdeath, Frost Tongue". The trigger names the
/// card by its full name and the head holds the comma short name, so two
/// normalizer strategies meet in one line.
#[test]
fn icingdeath_dies_creates_icingdeath_frost_tongue() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let icingdeath = scenario
        .add_creature(P0, "Icingdeath, Frost Tyrant", 4, 3)
        .as_legendary()
        .from_oracle_text_with_keywords(&["Flying", "Vigilance"], ICINGDEATH)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(murder).target_objects(&[icingdeath]).resolve();

    outcome.assert_zone(&[icingdeath], Zone::Graveyard);
    let state = outcome.state();
    let tokens = battlefield_tokens(state);
    assert_eq!(tokens.len(), 1, "exactly one token: {tokens:?}");
    let (token_id, token_name) = &tokens[0];
    assert_eq!(token_name, "Icingdeath, Frost Tongue");
    let token = &state.objects[token_id];
    assert_eq!(token.controller, P0);
    assert!(
        token.card_types.supertypes.contains(&Supertype::Legendary),
        "got {:?}",
        token.card_types
    );
    assert!(
        token.card_types.core_types.contains(&CoreType::Artifact),
        "got {:?}",
        token.card_types
    );
    assert!(
        token.card_types.subtypes.iter().any(|s| s == "Equipment"),
        "got {:?}",
        token.card_types
    );
    assert_eq!(token.color, vec![ManaColor::White]);
    assert_resolved_at_priority(state);
}

/// CR 606.3 + CR 111.4: Tamiyo, Compleated Sage's −7 creates exactly one
/// "Tamiyo's Notebook" with both quoted abilities. With the printed head the
/// apostrophe reads as a possessive, so the clause splitter keeps the second
/// quote ("{T}: Draw a card.") inside the token's text instead of splitting it
/// off as an unimplemented `"` chunk.
#[test]
fn tamiyo_minus_seven_creates_a_working_tamiyos_notebook() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The card pipeline passes MTGJSON's keyword list ("Compleated"), which is
    // what lets the reminder-bearing Compleated line parse as a keyword. The
    // face is re-applied with that hint, and since applying a face resets the
    // loyalty field, the 7 loyalty is seeded after it.
    let tamiyo = scenario
        .add_planeswalker_from_oracle(P0, "Tamiyo, Compleated Sage", "Tamiyo", 7, TAMIYO)
        .from_oracle_text_with_keywords(&["Compleated"], TAMIYO)
        .as_planeswalker_with_loyalty("Tamiyo", 7)
        .as_legendary()
        .id();
    let mountains = [
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
    ];
    let giant = scenario
        .add_creature_to_hand(P0, "Hill Giant", 3, 3)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
        .id();
    scenario.add_card_to_library_top(P0, "Library Filler");
    let mut runner = scenario.build();

    // Reach guard: the Compleated line is a keyword, so the loyalty abilities
    // sit at 0..=2 and index 2 is the −7. Tamiyo has 7 loyalty and the −7 is a
    // legal action now.
    {
        let state = runner.state();
        let object = &state.objects[&tamiyo];
        assert!(
            object.keywords.contains(&Keyword::Compleated),
            "got {:?}",
            object.keywords
        );
        assert_eq!(object.loyalty(Reader::Outside), Some(7));
        assert_eq!(
            object.counters(Reader::Outside).get(&CounterType::Loyalty),
            Some(&7)
        );
        let minus_seven = &object.abilities[2];
        assert_eq!(minus_seven.cost, Some(AbilityCost::Loyalty { amount: -7 }));
        assert_eq!(
            unimplemented_in_chain(minus_seven),
            Vec::<String>::new(),
            "the −7 must lower without an unimplemented clause"
        );
        assert!(
            legal_actions(state).contains(&GameAction::ActivateAbility {
                source_id: tamiyo,
                ability_index: 2,
                payment_mode: CastPaymentMode::Auto,
            }),
            "the −7 must be activatable"
        );
    }

    let outcome = runner.activate(tamiyo, 2).resolve();
    assert_resolved_at_priority(outcome.state());
    let tokens = battlefield_tokens(outcome.state());
    assert_eq!(tokens.len(), 1, "exactly one token: {tokens:?}");
    let (notebook, notebook_name) = tokens[0].clone();
    assert_eq!(notebook_name, "Tamiyo's Notebook");
    {
        let token = &outcome.state().objects[&notebook];
        assert!(
            token.card_types.supertypes.contains(&Supertype::Legendary),
            "got {:?}",
            token.card_types
        );
        assert_eq!(token.card_types.core_types, vec![CoreType::Artifact]);
        assert!(
            token.card_types.subtypes.iter().any(|s| s == "Book"),
            "got {:?}",
            token.card_types
        );
        assert!(token.color.is_empty(), "colorless, got {:?}", token.color);
    }

    // "Spells you cast cost {2} less to cast": two Mountains pay for Hill
    // Giant's {3}{R} (CR 601.2f).
    let cast = runner.cast(giant).resolve();
    cast.assert_zone(&[giant], Zone::Battlefield);
    for mountain in mountains {
        assert!(
            cast.state().objects[&mountain].tapped,
            "both Mountains pay the reduced cost"
        );
    }
    assert_resolved_at_priority(cast.state());

    // "{T}: Draw a card.": the Notebook has exactly one such ability, and it
    // draws one card.
    let draw_abilities: Vec<usize> = runner.state().objects[&notebook]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| {
            ability.cost == Some(AbilityCost::Tap)
                && matches!(ability.effect.as_ref(), Effect::Draw { .. })
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        draw_abilities.len(),
        1,
        "the Notebook must carry \"{{T}}: Draw a card.\": {:?}",
        runner.state().objects[&notebook].abilities
    );
    let drawn = runner.activate(notebook, draw_abilities[0]).resolve();
    drawn.assert_hand_drawn(P0, 1);
    assert!(drawn.state().objects[&notebook].tapped);
    assert_resolved_at_priority(drawn.state());
}
