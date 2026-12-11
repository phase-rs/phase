//! Hazezon, Shaper of Sand — desertwalk must reach the object on both keyword
//! routes, its Desert ETB must create two three-colour Sand Warriors, and the
//! landwalk qualifier must be read by the blocking rules.
//!
//! Oracle text and the printed keyword list are verbatim from
//! `client/public/card-data.json` (key `hazezon, shaper of sand`, snapshot
//! 2026-12-05).
//!
//! Colour-list class claim: 5 of the brief's 6 named cards are served — Hazezon,
//! Wasitora, Nekoru Queen, Sand Scout, Desert Warfare, and Godsire. Hazezon Tamar
//! is deferred: its `where X is … at that time` count binder fails before the
//! colour reader is reached (`Unimplemented("unparsed_quantity")`), a pre-existing
//! gap outside this change's seam.

use engine::game::combat::{can_block_pair, AttackTarget};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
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
            token.power,
            Some(1),
            "`create two 1/1 ...` sets the token's power — got {:?}",
            token.power
        );
        assert_eq!(
            token.toughness,
            Some(1),
            "`create two 1/1 ...` sets the token's toughness — got {:?}",
            token.toughness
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

/// CR 509.1b + CR 702.14c: pass the declare-attackers priority window and read
/// the legal attacker set the engine offers for `blocker` at the defending
/// player's declare-blockers prompt, where blocking restrictions are checked.
/// `None` means the engine never offers a block for that creature — the attacker
/// is unblockable, so no declaration is posed.
fn offered_block_targets(runner: &mut GameRunner, blocker: ObjectId) -> Option<Vec<ObjectId>> {
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers {
                valid_block_targets,
                ..
            } => {
                return Some(
                    valid_block_targets
                        .get(&blocker)
                        .cloned()
                        .unwrap_or_default(),
                )
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority before blockers must succeed");
            }
            WaitingFor::DeclareAttackers { .. } | WaitingFor::GameOver { .. } => return None,
            other => panic!("expected DeclareBlockers or Priority, got {other:?}"),
        }
    }
    None
}

/// CR 702.14c: a creature with landwalk can't be blocked as long as the
/// defending player controls at least one land with the specified land type.
/// Asserted in both directions so neither a permanently-unblockable attacker
/// nor an ignored qualifier can pass.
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

        runner.advance_to_combat();
        runner
            .declare_attackers(&[(hazezon, AttackTarget::Player(P1))])
            .expect("Hazezon must be able to attack the defending player");
        let offered = offered_block_targets(&mut runner, blocker);

        match (block_legal, offered) {
            (true, Some(targets)) => {
                assert!(
                    targets.contains(&hazezon),
                    "desert under defender = false: the blocker must be offered \
                     Hazezon as a legal block — got {targets:?}"
                );
                runner
                    .declare_blockers(&[(blocker, hazezon)])
                    .expect("the legal block must be accepted");
            }
            (false, offered) => assert!(
                offered
                    .as_ref()
                    .is_none_or(|targets| !targets.contains(&hazezon)),
                "desert under defender = true: the engine must never offer the \
                 block — got {offered:?}"
            ),
            (true, None) => panic!(
                "desert under defender = false: the block must be legal, but no \
                 declare-blockers prompt was ever posed for the blocker"
            ),
        }
    }
}
