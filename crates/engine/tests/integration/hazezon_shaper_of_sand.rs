//! Hazezon, Shaper of Sand — desertwalk must reach the object on both keyword
//! routes, its Desert ETB must create two three-colour Sand Warriors, and the
//! landwalk qualifier must be read by the blocking rules.
//!
//! Oracle text and the printed keyword list are verbatim from
//! `client/public/card-data.json` (key `hazezon, shaper of sand`, snapshot
//! 2026-12-05).
//!
//! Colour-list scope claim: what this patch delivers is colour- and type-line
//! parsing of a printed token colour list — one grammar behind both the leading
//! descriptor and the relative-pronoun suffix — witnessed below on Hazezon's
//! "1/1 red, green, and white Sand Warrior" and Godsire's "8/8 Beast … that's
//! red, green, and white", each reached through its printed ability.
//!
//! It does not deliver resolution for every card whose text prints such a list.
//! Two of the brief's named cards stay outside this seam because the gap sits
//! before the token clause, not in it:
//!
//! - Desert Warfare — "if you control five or more Deserts, create that many 1/1
//!   red, green, and white Sand Warrior creature tokens": the count binder
//!   (`positive_count_gate_qty`, `crates/phase-parser/src/parser/oracle_trigger.rs`)
//!   has no comparison-gate shape for "five or more", and "create that many"
//!   needs that bound quantity.
//! - Wasitora, Nekoru Queen — "If the player can't, you create a 3/3 black, red,
//!   and green Cat Dragon creature token with flying": the outcome reader
//!   (`crates/phase-parser/src/parser/oracle_effect/conditions.rs`) accepts "you
//!   can't" / "they can't", not "the player can't", so the token clause is
//!   unreachable in resolution.
//!
//! Hazezon Tamar is deferred: its `where X is … at that time` count binder fails
//! before the colour reader is reached (`Unimplemented("unparsed_quantity")`), a
//! pre-existing gap outside this change's seam.

use engine::game::combat::{can_block_pair, AttackTarget};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, Effect};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const HAZEZON: &str = "Hazezon, Shaper of Sand";

const HAZEZON_ORACLE: &str = "Desertwalk (This creature can't be blocked as long as defending player controls a Desert.)\nYou may play Desert lands from your graveyard.\nWhenever a Desert you control enters, create two 1/1 red, green, and white Sand Warrior creature tokens.";

/// CR 702.14a: landwalk's `[type]` is the type named inside the keyword word,
/// so `desertwalk` is `Landwalk("Desert")` — the Desert land subtype, not one
/// of the five basics. Both routes into `Keyword::from_str` must land it on the
/// object: MTGJSON's keyword-name list (`keywords: ["Desertwalk", "Landwalk"]`)
/// and the bare Oracle line with no keyword hints at all, which only the
/// standalone-line recovery admits.
#[test]
fn desertwalk_parses_with_and_without_mtgjson_keyword_names() {
    let routes: [(&str, &[&str]); 2] = [
        ("mtgjson keyword names", &["desertwalk", "landwalk"]),
        ("no keyword names", &[]),
    ];

    for (route, keyword_names) in routes {
        let mut scenario = GameScenario::new();
        let hazezon = scenario
            .add_creature(P0, HAZEZON, 3, 3)
            .from_oracle_text_with_keywords(keyword_names, HAZEZON_ORACLE)
            .id();
        let runner = scenario.build();
        let keywords = runner.state().objects[&hazezon].keywords.clone();

        let landwalks: Vec<Keyword> = keywords
            .iter()
            .filter(|keyword| matches!(keyword, Keyword::Landwalk(_)))
            .cloned()
            .collect();
        assert_eq!(
            landwalks,
            vec![Keyword::Landwalk("Desert".to_string())],
            "{route}: dropping the `desertwalk` arm in `impl FromStr for Keyword` \
             (or the `Landwalk` arm in the standalone-line recovery) fails this — \
             got {keywords:?}"
        );
        assert!(
            !keywords
                .iter()
                .any(|keyword| matches!(keyword, Keyword::Unknown(_))),
            "{route}: an unparsed keyword name must not reach the object — got {keywords:?}"
        );
    }

    // Design invariant (no CR backing): widening the table must not swallow
    // arbitrary words. The basic landwalks keep their own subtype, and an
    // invented word stays `Unknown` rather than becoming a catch-all landwalk.
    assert_eq!(
        "forestwalk".parse::<Keyword>().unwrap(),
        Keyword::Landwalk("Forest".to_string()),
        "the existing basic landwalk arms must be untouched"
    );
    assert_eq!(
        "desertwalk".parse::<Keyword>().unwrap(),
        Keyword::Landwalk("Desert".to_string()),
        "the desertwalk arm must map to the Desert subtype"
    );
    assert!(
        matches!("bushwalk".parse::<Keyword>().unwrap(), Keyword::Unknown(_)),
        "a non-land-type word must not be guessed into a landwalk qualifier"
    );
}

/// CR 111.3 + CR 111.4: the creating ability defines the token's
/// characteristics and sets its name and subtypes. CR 105.1: "red, green, and
/// white" is a three-colour list, so those words are colours — never type-line
/// words.
#[test]
fn desert_entry_creates_two_three_color_sand_warrior_tokens() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, HAZEZON, 3, 3, HAZEZON_ORACLE);
    let desert = scenario.add_real_card(P0, "Desert", Zone::Hand, db);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&desert].card_id;

    runner
        .act(GameAction::PlayLand {
            object_id: desert,
            card_id,
        })
        .expect("the Desert land play from hand must be accepted");
    runner.advance_until_stack_empty();

    let state = runner.state();
    let mut tokens = Vec::new();
    for object_id in &state.battlefield {
        let Some(object) = state.objects.get(object_id) else {
            continue;
        };
        if object.is_token && object.controller == P0 {
            tokens.push(object);
        }
    }

    assert_eq!(
        tokens.len(),
        2,
        "the Desert ETB trigger must create exactly two tokens — got {:?}",
        tokens
            .iter()
            .map(|token| token.name.as_str())
            .collect::<Vec<_>>()
    );

    for token in &tokens {
        assert_eq!(
            token.power(Reader::Outside),
            Some(1),
            "`create two 1/1 ...` sets the token's power — got {:?}",
            token.power(Reader::Outside)
        );
        assert_eq!(
            token.toughness(Reader::Outside),
            Some(1),
            "`create two 1/1 ...` sets the token's toughness — got {:?}",
            token.toughness(Reader::Outside)
        );

        assert_eq!(
            token.card_types.core_types,
            vec![CoreType::Creature],
            "the token is a creature and nothing else; colour words must not \
             enter the type line — got {:?}",
            token.card_types.core_types
        );
        let mut subtypes = token.card_types.subtypes.clone();
        subtypes.sort();
        assert_eq!(
            subtypes,
            vec!["Sand".to_string(), "Warrior".to_string()],
            "CR 111.4: the ability sets the subtypes to Sand Warrior; a comma \
             list read as type words leaves `Red,`/`Green,`/`And`/`White` here — \
             got {subtypes:?}"
        );

        assert_eq!(
            token.color.len(),
            3,
            "CR 105.1: three colours were named — got {:?}",
            token.color
        );
        for color in [ManaColor::Red, ManaColor::Green, ManaColor::White] {
            assert!(
                token.color.contains(&color),
                "CR 105.1: the token must be {color:?} — got {:?}",
                token.color
            );
        }
    }
}

const GODSIRE_ORACLE: &str =
    "Vigilance\n{T}: Create an 8/8 Beast creature token that's red, green, and white.";

/// CR 111.3 + CR 105.1: Godsire's complete printed activated ability is the
/// witness that the relative-pronoun colour list survives *dispatch* from a
/// full printed ability line — not only the token reader called in isolation —
/// and reaches the created object through the production activation pipeline
/// (CR 602.2a–b announcement, CR 601.2h cost payment, resolution).
///
/// CR 111.3: the creating ability defines the token's characteristics; CR 105.1:
/// "red, green, and white" is a three-colour list, so those words are colours,
/// never type-line words. Removing the suffix colour read in
/// `oracle_effect/token.rs` makes this test fail with an empty colour list while
/// the token is still an 8/8 Beast.
///
/// The token's *name* is deliberately not asserted: the engine labels a
/// subtype-named token by its subtype (the convention stated at
/// `death_by_dragons.rs:69`), while CR 111.4 would name this one "Beast Token".
/// Neither convention belongs in a colour-list witness.
#[test]
fn godsire_activation_creates_an_eight_eight_beast_exactly_red_green_white() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let godsire = scenario
        .add_creature_from_oracle(P0, "Godsire", 8, 8, GODSIRE_ORACLE)
        .id();
    let mut runner = scenario.build();

    // Reach-guard: the printed line dispatched to exactly one ability, and it is
    // the activated token-maker. `Vigilance` is a keyword line, so it must not
    // occupy an ability slot.
    let abilities = runner.state().objects[&godsire].abilities.clone();
    assert_eq!(
        abilities.len(),
        1,
        "the printed text is one activated ability plus a keyword — got {:?}",
        abilities.iter().map(|a| a.kind).collect::<Vec<_>>()
    );
    assert_eq!(abilities[0].kind, AbilityKind::Activated);
    let Effect::Token {
        colors: parsed_colors,
        ..
    } = &*abilities[0].effect
    else {
        panic!(
            "the full printed ability must dispatch to Effect::Token, got {:?}",
            abilities[0].effect
        );
    };
    assert_eq!(
        parsed_colors,
        &vec![ManaColor::Red, ManaColor::Green, ManaColor::White],
        "CR 105.1: the parsed ability must name the three colours before resolution"
    );

    let outcome = runner.activate(godsire, 0).resolve();
    let state = outcome.state();
    let tokens: Vec<_> = state
        .objects
        .values()
        .filter(|object| object.is_token)
        .collect();
    assert_eq!(tokens.len(), 1, "the activation must create one token");
    let beast = tokens[0];

    assert_eq!(
        beast.card_types.core_types,
        vec![CoreType::Creature],
        "the colour words must not reach the type line — got {:?}",
        beast.card_types.core_types
    );
    assert_eq!(
        beast.card_types.subtypes,
        vec!["Beast".to_string()],
        "CR 111.4: the ability sets the token's subtype; the colour words must \
         not reach it — got {:?}",
        beast.card_types.subtypes
    );
    assert_eq!(
        (
            beast.power(Reader::Outside),
            beast.toughness(Reader::Outside)
        ),
        (Some(8), Some(8)),
        "the printed `8/8` defines the token's size"
    );
    assert_eq!(
        beast.color.len(),
        3,
        "CR 105.1: exactly three colours were named — got {:?}",
        beast.color
    );
    for color in [ManaColor::Red, ManaColor::Green, ManaColor::White] {
        assert!(
            beast.color.contains(&color),
            "CR 105.1: the Beast must be {color:?} — got {:?}",
            beast.color
        );
    }
}

/// CR 509.1b + CR 702.14c: pass the declare-attackers priority window and read
/// the legal attacker set the engine offers for `blocker` at the defending
/// player's declare-blockers prompt, where blocking restrictions are checked.
/// A board whose attacker set includes a second, independently blockable
/// attacker must reach this prompt, so failing to reach it is a test bug, not
/// an observation.
fn offered_block_targets(runner: &mut GameRunner, blocker: ObjectId) -> Vec<ObjectId> {
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers {
                valid_block_targets,
                ..
            } => {
                return valid_block_targets
                    .get(&blocker)
                    .cloned()
                    .unwrap_or_default();
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority before blockers must succeed");
            }
            other => panic!("expected DeclareBlockers or Priority, got {other:?}"),
        }
    }
    panic!("the declare-blockers prompt was never reached");
}

/// CR 702.14c: a creature with landwalk can't be blocked as long as the
/// defending player controls at least one land with the specified land type.
/// Asserted in both directions so neither a permanently-unblockable attacker
/// nor an ignored qualifier can pass.
///
/// A second, independently blockable attacker is declared alongside Hazezon in
/// both boards. It guarantees the engine reaches the real block-declaration
/// boundary either way, so the offered set is a live prompt's set and not the
/// absence of a prompt read as "not offered". The other attacker must appear in
/// both sets; Hazezon must appear only in the board without the Desert.
#[test]
fn desertwalk_is_unblockable_only_while_the_defender_controls_a_desert() {
    let Some(db) = shared_card_db() else {
        return;
    };

    for (defender_has_desert, block_legal) in [(true, false), (false, true)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let hazezon = scenario
            .add_creature_from_oracle(P0, HAZEZON, 3, 3, HAZEZON_ORACLE)
            .id();
        let other_attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let blocker = scenario.add_creature(P1, "Shield Bearer", 0, 4).id();
        if defender_has_desert {
            scenario.add_real_card(P1, "Desert", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();

        assert_eq!(
            can_block_pair(runner.state(), blocker, hazezon),
            block_legal,
            "desert under defender = {defender_has_desert}: `can_block_pair` \
             must read the Desertwalk qualifier against the defending player's lands"
        );
        assert!(
            can_block_pair(runner.state(), blocker, other_attacker),
            "desert under defender = {defender_has_desert}: the second attacker \
             must stay blockable, so the prompt is presented in both boards"
        );

        runner.advance_to_combat();
        runner
            .declare_attackers(&[
                (hazezon, AttackTarget::Player(P1)),
                (other_attacker, AttackTarget::Player(P1)),
            ])
            .expect("both attackers must be able to attack the defending player");

        let offered = offered_block_targets(&mut runner, blocker);
        assert!(
            offered.contains(&other_attacker),
            "desert under defender = {defender_has_desert}: the live \
             declare-blockers prompt must offer the independently blockable \
             attacker — got {offered:?}"
        );
        assert_eq!(
            offered.contains(&hazezon),
            block_legal,
            "desert under defender = {defender_has_desert}: the engine must offer \
             Hazezon exactly when no Desert stops the block — got {offered:?}"
        );

        if block_legal {
            runner
                .declare_blockers(&[(blocker, hazezon)])
                .expect("the legal block must be accepted");
        }
    }
}
