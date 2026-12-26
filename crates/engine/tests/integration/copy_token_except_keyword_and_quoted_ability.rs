//! Cast-pipeline tests for ability grants in token-copy exceptions (CR 707.9a).
//!
//! 1. **Keyword + quoted-ability except body** — `"…except it has haste and
//!    \"At the beginning of the end step, sacrifice this token.\""` (Chandra,
//!    Flameshaper [+1]). Before the fix, `parse_it_has_keywords` consumed the
//!    entire tail as a keyword list and silently dropped the quoted ability, so
//!    the token kept haste but never gained the end-step sacrifice trigger.
//!    `become_copy_except::parse_it_has_keywords_then_quoted_ability` now peels
//!    the quoted ability off the keyword segment at ` and "`.
//!
//! 2. **Comma-anded keyword body inside an except clause** — `"…except it isn't
//!    legendary, is a Reflection in addition to its other types, and has
//!    haste."` (The Apprentice's Folly I/II). Before the fix, the clause
//!    splitter bisected the body at the comma before "and has haste" ("has"
//!    deconjugates to the clause verb "have"), orphaning "has haste" as an
//!    Unimplemented sub_ability so the token never gained haste. The comma
//!    splitter now suppresses the boundary when the chunk-so-far is inside an
//!    except clause and the continuation is a recognised except body.
//!
//! 3. **Explicit token subject** — Irenicus's Vile Duplication grants flying
//!    even when its separate supertype exception has nothing to remove.
//!    Mythos of Illuna must not trigger when its copy enters as a noncreature.
//!
//! CR references (verified against docs/MagicCompRules.txt):
//!   - CR 707.2: a token that's a copy of an object copies its copiable values.
//!   - CR 707.9a: a copy effect may cause the copy to gain an ability as part
//!     of the copying process.

use engine::game::casting::spell_has_legal_targets;
use engine::game::game_object::GameObject;
use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

/// CR 707.9a + CR 707.2: a token copy whose except clause grants a keyword AND
/// a quoted end-step-sacrifice ability must carry BOTH onto the created token —
/// the token has haste and is sacrificed at the next end step.
#[test]
fn copy_token_except_keyword_then_quoted_sacrifice_grants_both() {
    let mut scenario = GameScenario::new();
    // Cast in the post-combat main phase so advancing to the end step does not
    // stop at the declare-attackers turn-based action (CR 508.1).
    scenario.at_phase(Phase::PostCombatMain);

    // Copy source: a vanilla 3/3 P0 controls.
    let source = scenario.add_creature(P0, "Bear", 3, 3).id();

    // Synthetic sorcery carrying the Chandra-class copy line as a class fix
    // (not a single-card special case).
    let sorcery = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic Flame Copier",
            false,
            "Create a token that's a copy of target creature you control, except it has haste \
             and \"At the beginning of the end step, sacrifice this token.\"",
        )
        .id();

    let mut runner = scenario.build();
    runner.cast(sorcery).target_object(source).resolve();

    // The copy token exists, is a copy of Bear, and has haste.
    let token_id = {
        let state = runner.state();
        let tokens: Vec<_> = state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .filter(|o| o.is_token && o.name == "Bear")
            .collect();
        assert_eq!(
            tokens.len(),
            1,
            "exactly one copy token of Bear must be created"
        );
        let token = tokens[0];
        assert!(
            object_has_effective_keyword_kind(state, token.id, KeywordKind::Haste),
            "CR 707.9a: the copy token must gain haste from the except clause"
        );
        token.id
    };

    // Advance to the end step: the granted "At the beginning of the end step,
    // sacrifice this token" trigger must fire and move the token to the
    // graveyard. REVERT-GUARD: without the keyword-then-quoted-ability fix the
    // quoted sacrifice ability is dropped, so the token survives the end step.
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    // REVERT-GUARD: the granted "At the beginning of the end step, sacrifice
    // this token" ability must fire and sacrifice the copy token. A token that
    // moves to the graveyard ceases to exist (CR 111.8 + CR 704.5d), so the
    // discriminating observation is that the token is no longer on the
    // battlefield. Without the keyword-then-quoted-ability parser fix (or the
    // token-copy GrantTrigger runtime application), the quoted sacrifice ability
    // is dropped and the copy token survives the end step on the battlefield.
    let state = runner.state();
    let token_still_on_battlefield = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .any(|o| o.id == token_id);
    assert!(
        !token_still_on_battlefield,
        "CR 707.9a: the granted end-step sacrifice ability must sacrifice the copy token \
         (token must have left the battlefield)"
    );
    // The token object ceased to exist as a graveyard token (CR 111.8).
    assert!(
        !state.objects.contains_key(&token_id)
            || state.objects.get(&token_id).map(|o| o.zone) != Some(Zone::Battlefield),
        "the sacrificed copy token must not remain a battlefield object"
    );
}

/// CR 707.9a + CR 604.1: a token copy whose except clause grants a quoted
/// static ability must carry that static onto the copy as part of its copiable
/// values, so the granted static immediately affects the objects it describes.
#[test]
fn copy_token_except_quoted_static_grants_static_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let source = scenario
        .add_creature(P0, "Bear", 3, 3)
        .with_subtypes(vec!["Bear"])
        .id();

    let sorcery = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic Static Copier",
            false,
            "Create a token that's a copy of target creature you control, except it has \
             \"Other Bears you control get +1/+1.\"",
        )
        .id();

    let mut runner = scenario.build();
    runner.cast(sorcery).target_object(source).resolve();

    let state = runner.state();
    let source_obj = state.objects.get(&source).expect("source Bear exists");
    assert_eq!(
        source_obj.power(Reader::Outside),
        Some(4),
        "CR 707.9a: the token's quoted static ability must grant +1/+1 to other Bears"
    );
    assert_eq!(
        source_obj.toughness(Reader::Outside),
        Some(4),
        "CR 707.9a: the token's quoted static ability must grant +1/+1 to other Bears"
    );

    let token = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .find(|o| o.is_token && o.name == "Bear")
        .expect("copy token exists");
    assert!(
        !token.static_definitions.is_empty(),
        "CR 707.9a: the quoted static must be stamped onto the copy token"
    );
}

/// CR 707.9a + CR 707.2: a token copy whose except clause is a comma-anded body
/// list ending in ", and has <keyword>" must apply every body — including the
/// trailing keyword — so the token is non-legendary, gains the added subtype,
/// AND has the trailing keyword (haste).
#[test]
fn copy_token_except_comma_and_keyword_body_applies_trailing_keyword() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Copy source: a LEGENDARY 3/3 P0 controls, so the "isn't legendary" body is
    // observable on the token (the source keeps Legendary; the copy loses it).
    let source = scenario
        .add_creature(P0, "Legend Bear", 3, 3)
        .as_legendary()
        .id();

    let sorcery = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic Reflection Copier",
            false,
            "Create a token that's a copy of target creature you control, except it isn't \
             legendary, is a Reflection in addition to its other types, and has haste.",
        )
        .id();

    let mut runner = scenario.build();
    runner.cast(sorcery).target_object(source).resolve();

    let state = runner.state();
    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.is_token && o.name == "Legend Bear")
        .collect();
    assert_eq!(tokens.len(), 1, "exactly one copy token must be created");
    let token = tokens[0];

    // Each except body must have applied:
    assert!(
        !token.card_types.supertypes.contains(&Supertype::Legendary),
        "CR 707.9a: the copy token must NOT be legendary (\"except it isn't legendary\")"
    );
    assert!(
        token.card_types.subtypes.iter().any(|s| s == "Reflection"),
        "CR 707.9a: the copy token must gain the Reflection subtype"
    );
    // REVERT-GUARD: without the comma-splitter except-continuation fix, "and has
    // haste" is orphaned as an Unimplemented sub_ability and the token lacks
    // haste — this assertion fails.
    assert!(
        object_has_effective_keyword_kind(state, token.id, KeywordKind::Haste),
        "CR 707.9a: the trailing \", and has haste\" except body must grant haste to the token"
    );
}

fn only_battlefield_token(state: &GameState) -> &GameObject {
    let mut tokens = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|obj| obj.is_token);
    let token = tokens.next().expect("copy token");
    assert!(tokens.next().is_none(), "expected exactly one token");
    token
}

#[test]
fn mythos_paid_with_red_and_green_copying_island_has_no_entry_trigger() {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Mythos of Illuna",
            false,
            "Create a token that's a copy of target permanent. If {R}{G} was spent to cast this spell, instead create a token that's a copy of that permanent, except the token has \"When this token enters, if it's a creature, it fights up to one target creature you don't control.\"",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    // CR 107.4a + CR 107.4b: red and green pay the generic part of {2}{U}{U}.
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    // CR 601.2c + CR 601.2h: select the Island and verify actual payment on the spell.
    let mut cast = runner.cast(spell).target_object(island).commit();
    assert_eq!(cast.state().stack.len(), 1);
    let paid = &cast.state().objects[&spell];
    assert_eq!(paid.zone, Zone::Stack);
    assert_eq!(paid.mana_spent_to_cast_amount, 4);
    assert_eq!(paid.colors_spent_to_cast.blue, 2);
    assert_eq!(paid.colors_spent_to_cast.red, 1);
    assert_eq!(paid.colors_spent_to_cast.green, 1);

    // CR 117.4: resolve only the spell. Draining the stack would hide a spurious trigger.
    cast.act(GameAction::PassPriority).expect("P0 passes");
    cast.act(GameAction::PassPriority).expect("P1 passes");
    let state = cast.state();
    // CR 608.2n + CR 701.7a: the sorcery has finished creating exactly one token.
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert_eq!(state.objects[&island].zone, Zone::Battlefield);
    let token = only_battlefield_token(state);
    // CR 111.2 + CR 707.2: the caster owns and controls the copy of the chosen land.
    assert_eq!((token.owner, token.controller), (P0, P0));
    assert_eq!(token.name, "Island");
    assert!(token.card_types.supertypes.contains(&Supertype::Basic));
    assert!(token.card_types.core_types.contains(&CoreType::Land));
    assert!(token.card_types.subtypes.iter().any(|s| s == "Island"));
    assert!(!token.card_types.core_types.contains(&CoreType::Creature));
    // CR 603.4 + CR 603.6a: the intervening condition is false as the Island enters.
    assert!(
        state.stack.is_empty(),
        "unexpected entry trigger: {:?}",
        state.stack
    );
    // CR 117.3b + CR 117.5: the active player gets priority after processing triggers.
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn copy_token_named_subject_grants_flying_independent_of_legendary() {
    let db = shared_card_db().expect("card db");
    let setup = || {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let opponent = scenario.add_real_card(P1, "Memnite", Zone::Battlefield, db);
        let spell = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Irenicus's Vile Duplication",
                false,
                "Create a token that's a copy of target creature you control, except the token has flying and it isn't legendary.",
            )
            .id();
        (scenario, spell, opponent)
    };

    // CR 115.1a + CR 109.5: an opponent's creature alone cannot satisfy
    // the required "target creature you control" slot.
    let (scenario, spell, opponent) = setup();
    let runner = scenario.build();
    let state = runner.state();
    let card = &state.objects[&spell];
    assert_eq!(card.zone, Zone::Hand);
    let decoy = &state.objects[&opponent];
    assert_eq!((decoy.zone, decoy.controller), (Zone::Battlefield, P1));
    assert!(decoy.card_types.core_types.contains(&CoreType::Creature));
    assert!(!spell_has_legal_targets(state, card, P0));

    for (name, power, toughness, owner, legendary) in [
        ("Svella, Ice Shaper", 2, 4, P1, true),
        ("Grizzly Bears", 2, 2, P0, false),
    ] {
        let (mut scenario, spell, _) = setup();
        scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
        let donor = scenario.add_real_card(owner, name, Zone::Battlefield, db);
        let aura = (owner == P1).then(|| {
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 5],
            );
            scenario.add_real_card(P0, "Mind Control", Zone::Hand, db)
        });
        let mut runner = scenario.build();
        if let Some(aura) = aura {
            // CR 115.1b + CR 303.4a + CR 303.4b: Mind Control targets Svella and
            // changes control of the creature it enchants.
            assert_eq!(runner.state().objects[&donor].controller, P1);
            let control = runner.cast(aura).target_object(donor).resolve();
            control.assert_zone(&[aura], Zone::Battlefield);
            assert!(control.state().stack.is_empty());
            assert!(matches!(
                control.final_waiting_for(),
                WaitingFor::Priority { player: P0 }
            ));
            assert_eq!(
                control.state().objects[&aura].attached_to,
                Some(donor.into())
            );
        }
        let state = runner.state();
        assert_eq!(state.objects[&donor].controller, P0);
        assert!(spell_has_legal_targets(state, &state.objects[&spell], P0));

        // CR 601.2c: choose this particular creature at announcement.
        let outcome = runner.cast(spell).target_object(donor).resolve();
        // CR 608.2n + CR 117.5: the spell has finished and state-based
        // actions have been checked before priority returns.
        outcome.assert_zone(&[spell], Zone::Graveyard);
        outcome.assert_zone(&[donor], Zone::Battlefield);
        let state = outcome.state();
        assert!(state.stack.is_empty());
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));

        // CR 701.7a + CR 111.2: the caster creates and owns one token,
        // even when a different player owns the chosen creature.
        let token = only_battlefield_token(state);
        assert_eq!((token.owner, token.controller), (P0, P0));
        let original = &state.objects[&donor];
        assert_eq!((original.owner, original.controller), (owner, P0));
        // CR 707.2: copy the selected creature's name and printed stats.
        assert_eq!(original.name, name);
        assert_eq!(original.power(Reader::Outside), Some(power));
        assert_eq!(original.toughness(Reader::Outside), Some(toughness));
        assert_eq!(token.name, name);
        assert_eq!(token.power(Reader::Outside), Some(power));
        assert_eq!(token.toughness(Reader::Outside), Some(toughness));

        // CR 707.9b + CR 205.4b: only Legendary is removed. Snow survives,
        // and the pair does not invoke the legend rule (CR 704.5j).
        assert_eq!(
            original
                .card_types
                .supertypes
                .contains(&Supertype::Legendary),
            legendary
        );
        assert_eq!(
            original.card_types.supertypes.contains(&Supertype::Snow),
            legendary
        );
        assert_eq!(
            token.card_types.supertypes.contains(&Supertype::Snow),
            legendary
        );
        assert!(!token.card_types.supertypes.contains(&Supertype::Legendary));
        // CR 707.9a: flying is an unconditional grant to the copy.
        assert!(
            object_has_effective_keyword_kind(state, token.id, KeywordKind::Flying),
            "{name}"
        );
        assert!(!object_has_effective_keyword_kind(
            state,
            donor,
            KeywordKind::Flying
        ));
    }
}
