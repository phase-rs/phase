//! Private-prompt projection: non-choosers learn nothing about private-pile
//! eligibility from either `DigChoice` prompt (F1 + P1sec).
//!
//! CARD TEXTS (Scryfall/MTGJSON-verified verbatim; consts below for parsed
//! cards, quoted here for resolver-level cover):
//! * Planar Genesis ({G}{U} instant): "Look at the top four cards of your
//!   library. You may put a land card from among them onto the battlefield
//!   tapped. If you don't, put a card from among them into your hand. Put the
//!   rest on the bottom of your library in a random order."
//! * Choco, Seeker of Paradise (3/5 legendary Bird): "Whenever one or more
//!   Birds you control attack, look at that many cards from the top of your
//!   library. You may put one of them into your hand. Then put any number of
//!   land cards from among them onto the battlefield tapped and the rest into
//!   your graveyard." + "Landfall — Whenever a land you control enters, Choco
//!   gets +1/+0 until end of turn."
//! * Wakanda Forever! ({4}{G}{G} sorcery): "Reveal the top six cards of your
//!   library. You may put a permanent card from among them onto the battlefield
//!   with an indestructible counter on it. You may put a permanent card from
//!   among them into your hand. Put the rest into your graveyard."
//! * Strategic Planning ({1}{U} sorcery): "Look at the top three cards of your
//!   library. Put one of them into your hand and the rest into your graveyard."
//! * Gather the Pack ({1}{G} sorcery): "Reveal the top five cards of your
//!   library. You may put a creature card from among them into your hand. Put
//!   the rest into your graveyard." (+ spell-mastery rider, inactive with an
//!   empty graveyard)
//! * Merfolk Branchwalker (standing-explore cover): "When this creature enters,
//!   it explores. (Reveal the top card of your library. Put that card into your
//!   hand if it's a land. Otherwise, put a +1/+1 counter on this creature,
//!   then put the card back or put it into your graveyard.)"
//! * Aurora Awakener (standing-reveal-until cover): "Trample" / "Vivid — When
//!   this creature enters, reveal cards from the top of your library until you
//!   reveal X permanent cards, where X is the number of colors among permanents
//!   you control. Put any number of those permanent cards onto the battlefield,
//!   then put the rest of the revealed cards on the bottom of your library in a
//!   random order."
//! * Master of Predicaments (nearest printed shape to `Effect::ChooseCard`;
//!   paper M15/PLST): "Flying" / "Whenever this creature deals combat damage to
//!   a player, choose a card in your hand. That player guesses whether the
//!   card's mana value is greater than 4. If the player guessed wrong, you may
//!   cast the card without paying its mana cost."
//!
//! ROW MAP (verification matrix): R1 PG first prompt (+ 0-land and short-library
//! hostiles), R2 Choco pending second-keep strip (+ 0-land hostile), R3 Choco
//! sentinel second count (+ landless-remainder hostile), R4 Wakanda public pile
//! (+ Gather 0-eligible hostile), R5 Strategic Planning identity, R8 legacy
//! snapshot compat, R-json projection+serde survival, H4 turn-controller view,
//! R-compat standing-writer carriage (choose_card / explore / reveal_until).
//! R7 (opponent, unseated-spectator, and seated-spectator routes agree
//! byte-for-byte) is folded into every non-chooser projection assertion via
//! `assert_non_chooser_routes_agree`.

use engine::game::combat::AttackTarget;
use engine::game::effects::resolve_ability_chain;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::game::zones::create_object;
use engine::types::ability::{
    DigRestOrder, Effect, QuantityExpr, ResolvedAbility, RevealUntilDisposition, TargetFilter,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::{EtbTapState, Zone};

/// Verbatim Oracle text — a paraphrase can take a different parser branch and
/// go green while the real card stays broken.
const PLANAR_GENESIS: &str = "Look at the top four cards of your library. You may put a land card from among them onto the battlefield tapped. If you don't, put a card from among them into your hand. Put the rest on the bottom of your library in a random order.";

/// Verbatim Oracle text (trigger paragraph + Landfall paragraph).
const CHOCO_ORACLE: &str = "Whenever one or more Birds you control attack, look at that many cards from the top of your library. You may put one of them into your hand. Then put any number of land cards from among them onto the battlefield tapped and the rest into your graveyard.\nLandfall — Whenever a land you control enters, Choco gets +1/+0 until end of turn.";

/// Verbatim Oracle text.
const WAKANDA_ORACLE: &str = "Reveal the top six cards of your library. You may put a permanent card from among them onto the battlefield with an indestructible counter on it. You may put a permanent card from among them into your hand. Put the rest into your graveyard.";

/// Verbatim Oracle text.
const STRATEGIC_PLANNING: &str = "Look at the top three cards of your library. Put one of them into your hand and the rest into your graveyard.";

/// Verbatim Oracle text (base clause; the spell-mastery rider is inactive with
/// an empty graveyard).
const GATHER_THE_PACK: &str = "Reveal the top five cards of your library. You may put a creature card from among them into your hand. Put the rest into your graveyard.\nSpell mastery — If there are two or more instant and/or sorcery cards in your graveyard, put up to two creature cards from among the revealed cards into your hand instead of one.";

fn planar_genesis_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
        generic: 0,
    }
}

fn wakanda_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        generic: 4,
    }
}

fn strategic_planning_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 1,
    }
}

fn gather_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Green],
        generic: 1,
    }
}

fn add_mana(runner: &mut GameRunner, ty: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(ty, ObjectId(0), false, vec![]);
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

/// Put a typed card into P0's library. `create_object` appends to the
/// library's back, so the first-added card is the top of the library.
fn add_library_card(runner: &mut GameRunner, name: &str, core_type: CoreType) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    let id = create_object(
        runner.state_mut(),
        card_id,
        P0,
        name.to_string(),
        Zone::Library,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(core_type);
    id
}

/// R7, folded into every non-chooser projection assertion: the opponent, the
/// unseated spectator, and the seated-spectator wire route
/// (`PlayerId(u8::MAX)`, the `SPECTATOR_PLAYER_ID` precedent) must agree
/// byte-for-byte on the prompt. Returns the shared prompt for value asserts.
fn assert_non_chooser_routes_agree(state: &GameState) -> WaitingFor {
    let opp = filter_state_for_viewer(state, P1);
    let unseated = filter_state_for_unseated_viewer(state);
    let seated_spectator = filter_state_for_viewer(state, PlayerId(u8::MAX));
    assert_eq!(
        opp.waiting_for, unseated.waiting_for,
        "opponent and unseated spectator must see the same prompt"
    );
    assert_eq!(
        opp.waiting_for, seated_spectator.waiting_for,
        "opponent and seated spectator must see the same prompt"
    );
    opp.waiting_for.clone()
}

/// The pile SIZE is public; every identity in it must be blanked.
fn assert_placeholders(ids: &[ObjectId], len: usize, what: &str) {
    assert_eq!(ids.len(), len, "{what} has the public pile size");
    assert!(
        ids.iter().all(|id| *id == ObjectId(0)),
        "{what} must be fully blanked, got {ids:?}"
    );
}

/// The Priority-empty halt: the stack is empty and the spell fully resolved.
fn assert_priority_empty(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected a Priority halt, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty at the Priority halt"
    );
}

/// Declare `attackers` against P1 from P0's precombat main phase.
fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "expected the declare-attackers prompt, got {:?}",
        runner.state().waiting_for
    );
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(P1)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("attack declaration is accepted");
}

struct PgPause {
    runner: GameRunner,
    /// The looked-at pile, topmost first.
    looked: Vec<ObjectId>,
    land_ids: Vec<ObjectId>,
    /// The card staged below the looked-at pile; present only for a full
    /// four-card window, which the look cannot swallow.
    sentinel: Option<ObjectId>,
}

/// Planar Genesis looks at the top four cards of its controller's library.
const PG_LOOK_COUNT: usize = 4;

/// Cast Planar Genesis into a `top`-card window with `lands` leading lands,
/// paused at the first `DigChoice`. A "Deep Sentinel" is staged below the
/// window only when `top >= PG_LOOK_COUNT`; a shorter window is the whole
/// library.
fn pg_first_prompt(lands: usize, top: usize) -> PgPause {
    assert!(lands <= top);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Planar Genesis", true, PLANAR_GENESIS);
    builder.with_mana_cost(planar_genesis_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    let mut looked = Vec::new();
    let mut land_ids = Vec::new();
    for index in 0..top {
        if index < lands {
            let id = add_library_card(&mut runner, &format!("LookLand{index}"), CoreType::Land);
            looked.push(id);
            land_ids.push(id);
        } else {
            looked.push(add_library_card(
                &mut runner,
                &format!("LookBear{index}"),
                CoreType::Creature,
            ));
        }
    }
    let sentinel = (top >= PG_LOOK_COUNT)
        .then(|| add_library_card(&mut runner, "Deep Sentinel", CoreType::Creature));
    add_mana(&mut runner, ManaType::Green, 1);
    add_mana(&mut runner, ManaType::Blue, 1);

    runner.cast(spell_id).resolve();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DigChoice { .. }),
        "the cast must pause at the first DigChoice, got {:?}",
        runner.state().waiting_for
    );
    PgPause {
        runner,
        looked,
        land_ids,
        sentinel,
    }
}

struct ChocoPause {
    runner: GameRunner,
    /// The looked-at pile (four cards), topmost first.
    looked: Vec<ObjectId>,
    land_ids: Vec<ObjectId>,
    nonland_ids: Vec<ObjectId>,
    sentinel: ObjectId,
    choco: ObjectId,
}

/// Choco + three crows attack (four Birds look at four), paused at the first
/// `DigChoice`. `lands` of the four are lands (topmost), the rest creatures.
fn choco_look_four(lands: usize) -> ChocoPause {
    assert!(lands <= 4);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let choco = scenario
        .add_creature_from_oracle(P0, "Choco, Seeker of Paradise", 3, 5, CHOCO_ORACLE)
        .with_subtypes(vec!["Bird"])
        .id();
    let mut birds = vec![choco];
    for name in ["Storm Crow A", "Storm Crow B", "Storm Crow C"] {
        birds.push(
            scenario
                .add_creature(P0, name, 1, 2)
                .with_subtypes(vec!["Bird"])
                .id(),
        );
    }
    let mut runner = scenario.build();

    let mut looked = Vec::new();
    let mut land_ids = Vec::new();
    let mut nonland_ids = Vec::new();
    for index in 0..4 {
        if index < lands {
            let id = add_library_card(&mut runner, &format!("LookLand{index}"), CoreType::Land);
            looked.push(id);
            land_ids.push(id);
        } else {
            let id = add_library_card(&mut runner, &format!("LookBear{index}"), CoreType::Creature);
            looked.push(id);
            nonland_ids.push(id);
        }
    }
    let sentinel = add_library_card(&mut runner, "Deep Sentinel", CoreType::Creature);

    attack(&mut runner, &birds);
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DigChoice { .. }),
        "the trigger must pause at the first DigChoice, got {:?}",
        runner.state().waiting_for
    );
    ChocoPause {
        runner,
        looked,
        land_ids,
        nonland_ids,
        sentinel,
        choco,
    }
}

/// R1 (F1 core): CR 701.20e — a 1-land pile and a 3-land pile project
/// byte-identical first prompts to every non-chooser (full-pile placeholder
/// selectables, printed count 1, no second-keep payload), while the chooser
/// sees the true 1-vs-3 eligibility and completes the keep. Pre-fix the
/// opponent saw 1 vs 3 selectables — the leak.
#[test]
fn pg_first_prompt_hides_eligibility_across_land_counts() {
    for lands in [1, 3] {
        let mut pause = pg_first_prompt(lands, 4);
        // Private-pile premise: a "look at" dig records no public reveal.
        for id in &pause.looked {
            assert!(
                !pause.runner.state().revealed_cards.contains(id),
                "PG looks privately (CR 701.20e), so no reveal marker may exist"
            );
        }
        // Reach-guard: the chooser sees the true eligibility split.
        match &pause.runner.state().waiting_for {
            WaitingFor::DigChoice {
                player,
                cards,
                keep_count,
                up_to,
                selectable_cards,
                kept_destination,
                second_keep,
                public_keep_count,
                ..
            } => {
                assert_eq!(*player, P0, "P0 looks and chooses");
                assert_eq!(*cards, pause.looked, "look at the top four cards");
                assert_eq!(*keep_count, 1);
                assert!(*up_to, "the land keep is optional");
                assert_eq!(*kept_destination, Some(Zone::Battlefield));
                assert_eq!(
                    *selectable_cards, pause.land_ids,
                    "chooser sees the true {lands}-land eligibility"
                );
                assert!(
                    second_keep.is_none(),
                    "the conditional hand keep is fenced: no pending payload"
                );
                assert_eq!(*public_keep_count, Some(1), "printed count carried");
            }
            other => panic!("expected DigChoice, got {other:?}"),
        }

        let opp = assert_non_chooser_routes_agree(pause.runner.state());
        match &opp {
            WaitingFor::DigChoice {
                cards,
                keep_count,
                up_to,
                selectable_cards,
                second_keep,
                public_keep_count,
                ..
            } => {
                assert_placeholders(cards, 4, "opponent cards");
                assert_eq!(*keep_count, 1, "printed count, not eligibility");
                assert!(*up_to);
                assert_placeholders(selectable_cards, 4, "opponent selectables");
                assert!(
                    second_keep.is_none(),
                    "no pending payload to strip (fence-consistent)"
                );
                assert_eq!(*public_keep_count, Some(1));
            }
            other => panic!("expected DigChoice, got {other:?}"),
        }

        // Chooser completion: keep a land; the rest bottom as a set.
        let land = pause.land_ids[0];
        pause
            .runner
            .act(GameAction::SelectCards { cards: vec![land] })
            .expect("taking the land must be accepted");
        assert_priority_empty(&pause.runner);
        pause.runner.advance_until_stack_empty();
        let st = pause.runner.state();
        assert_eq!(st.objects[&land].zone, Zone::Battlefield);
        assert!(st.objects[&land].tapped, "the taken land enters tapped");
        let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
        assert_eq!(library.len(), 4, "three bottomed plus the sentinel");
        let bottom: std::collections::HashSet<ObjectId> =
            library[library.len() - 3..].iter().copied().collect();
        let rest: std::collections::HashSet<ObjectId> = pause
            .looked
            .iter()
            .copied()
            .filter(|id| *id != land)
            .collect();
        assert_eq!(
            bottom, rest,
            "the bottom three are exactly the unkept cards"
        );
        assert!(st.players[0].hand.is_empty(), "nothing went to hand");
        let sentinel = pause
            .sentinel
            .expect("a four-card window stages a sentinel");
        assert_eq!(st.objects[&sentinel].zone, Zone::Library);
    }
}

/// R1 cross-fixture identity: the 1-land and 3-land opponent prompts are
/// byte-identical. This is the assertion that flips on revert (1 vs 3
/// selectables pre-fix).
#[test]
fn pg_first_prompt_opponent_views_agree_across_land_counts() {
    let one = pg_first_prompt(1, 4);
    let three = pg_first_prompt(3, 4);
    let opp_one = filter_state_for_viewer(one.runner.state(), P1);
    let opp_three = filter_state_for_viewer(three.runner.state(), P1);
    assert_eq!(
        opp_one.waiting_for, opp_three.waiting_for,
        "CR 701.20e: the land count among looked-at cards is private"
    );
}

/// R1 hostile: CR 608.2d + CR 701.20e — a 0-land pile projects the FULL pile
/// (4 placeholders, not 0) with the printed count; the empty submit on the
/// `up_to` prompt bottoms all four (`kept.len() <= keep_count` gate).
#[test]
fn pg_zero_land_pile_projects_full_pile_and_completes_on_empty_submit() {
    let mut pause = pg_first_prompt(0, 4);
    match &pause.runner.state().waiting_for {
        WaitingFor::DigChoice {
            keep_count,
            selectable_cards,
            ..
        } => {
            assert_eq!(*keep_count, 1);
            assert!(
                selectable_cards.is_empty(),
                "no land is selectable, got {selectable_cards:?}"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let opp = assert_non_chooser_routes_agree(pause.runner.state());
    match &opp {
        WaitingFor::DigChoice {
            keep_count,
            selectable_cards,
            ..
        } => {
            assert_eq!(*keep_count, 1);
            assert_placeholders(selectable_cards, 4, "opponent selectables");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    pause
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining on an up_to prompt must be accepted");
    assert_priority_empty(&pause.runner);
    pause.runner.advance_until_stack_empty();
    let st = pause.runner.state();
    let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
    assert_eq!(library.len(), 5, "four bottomed plus the sentinel");
    let bottom: std::collections::HashSet<ObjectId> =
        library[library.len() - 4..].iter().copied().collect();
    assert_eq!(
        bottom,
        pause.looked.iter().copied().collect(),
        "the bottom four are exactly the looked-at cards"
    );
    assert!(st.players[0].hand.is_empty(), "nothing went to hand");
    assert!(st.battlefield.is_empty(), "no land entered");
}

/// R1 hostile: CR 101.3 + CR 609.3 — a library of exactly two cards projects a
/// 2-card pile (the look is limited by the library's size); the look takes the
/// whole library, and the keep completes with the one unkept card bottomed as
/// the entire library.
#[test]
fn pg_short_library_projects_clamped_pile() {
    let mut pause = pg_first_prompt(1, 2);
    assert_eq!(pause.sentinel, None, "a 2-card window stages no sentinel");
    assert_eq!(
        pause.runner.state().players[0].library.len(),
        2,
        "the library holds exactly the two looked-at cards"
    );
    match &pause.runner.state().waiting_for {
        WaitingFor::DigChoice { cards, .. } => {
            assert_eq!(*cards, pause.looked, "only two cards were looked at");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let opp = assert_non_chooser_routes_agree(pause.runner.state());
    match &opp {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            public_keep_count,
            ..
        } => {
            assert_placeholders(cards, 2, "opponent cards");
            assert_eq!(*keep_count, 1, "printed count clamped by the pile");
            assert_placeholders(selectable_cards, 2, "opponent selectables");
            assert_eq!(*public_keep_count, Some(1));
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let land = pause.land_ids[0];
    pause
        .runner
        .act(GameAction::SelectCards { cards: vec![land] })
        .expect("taking the land must be accepted");
    assert_priority_empty(&pause.runner);
    pause.runner.advance_until_stack_empty();
    let st = pause.runner.state();
    assert_eq!(st.objects[&land].zone, Zone::Battlefield);
    assert!(st.objects[&land].tapped, "the taken land enters tapped");
    let library: Vec<ObjectId> = st.players[0].library.iter().copied().collect();
    assert_eq!(
        library,
        [pause.looked[1]],
        "the library is exactly the one bottomed rest card"
    );
    assert!(st.players[0].hand.is_empty(), "nothing went to hand");
}

/// R2: CR 701.20e + CR 608.2c — the pending second keep's existence is printed
/// but its contents are secret: 1-land and 3-land piles project `second_keep:
/// None` to every non-chooser, while the chooser sees the true 1-vs-3 pending
/// selectables and completes the first keep. Pre-fix the pending 1 vs 3 showed.
#[test]
fn choco_first_prompt_strips_pending_second_keep() {
    for lands in [1, 3] {
        let mut pause = choco_look_four(lands);
        for id in &pause.looked {
            assert!(
                !pause.runner.state().revealed_cards.contains(id),
                "Choco looks privately (CR 701.20e), so no reveal marker may exist"
            );
        }
        // Reach-guard: the chooser sees the true pending land split.
        match &pause.runner.state().waiting_for {
            WaitingFor::DigChoice {
                cards,
                keep_count,
                up_to,
                selectable_cards,
                kept_destination,
                second_keep,
                ..
            } => {
                assert_eq!(*cards, pause.looked, "four Birds attacked, look at four");
                assert_eq!(*keep_count, 1);
                assert!(*up_to, "the hand keep is optional");
                assert_eq!(*kept_destination, Some(Zone::Hand));
                assert_eq!(
                    *selectable_cards, pause.looked,
                    "the hand keep is unfiltered"
                );
                let pending = second_keep.as_ref().expect("a second keep is pending");
                assert_eq!(
                    pending.selectable_cards, pause.land_ids,
                    "chooser sees the true {lands}-land pending split"
                );
            }
            other => panic!("expected the hand-keep DigChoice, got {other:?}"),
        }

        let opp = assert_non_chooser_routes_agree(pause.runner.state());
        match &opp {
            WaitingFor::DigChoice {
                cards,
                keep_count,
                selectable_cards,
                second_keep,
                public_keep_count,
                ..
            } => {
                assert_placeholders(cards, 4, "opponent cards");
                assert_eq!(*keep_count, 1);
                assert_placeholders(selectable_cards, 4, "opponent selectables");
                assert!(
                    second_keep.is_none(),
                    "the pending payload is stripped wholesale"
                );
                assert_eq!(*public_keep_count, Some(1));
            }
            other => panic!("expected DigChoice, got {other:?}"),
        }

        // Guard: the chooser completes the first keep (exactly 1, valid under
        // the settled `Up(1)`), raising the land prompt over the remainder.
        let taken = pause.looked[0];
        pause
            .runner
            .act(GameAction::SelectCards { cards: vec![taken] })
            .expect("keeping exactly 1 must be accepted");
        match &pause.runner.state().waiting_for {
            WaitingFor::DigChoice {
                kept_destination, ..
            } => {
                assert_eq!(
                    *kept_destination,
                    Some(Zone::Battlefield),
                    "the first keep completed into the land prompt"
                );
            }
            other => panic!("expected the land-keep DigChoice, got {other:?}"),
        }
    }
}

/// R2 cross-fixture identity: the 1-land and 3-land opponent first prompts are
/// byte-identical (pending 1 vs 3 pre-fix).
#[test]
fn choco_first_prompt_opponent_views_agree_across_land_counts() {
    let one = choco_look_four(1);
    let three = choco_look_four(3);
    let opp_one = filter_state_for_viewer(one.runner.state(), P1);
    let opp_three = filter_state_for_viewer(three.runner.state(), P1);
    assert_eq!(
        opp_one.waiting_for, opp_three.waiting_for,
        "CR 701.20e: the pending land count is private"
    );
}

/// R2 hostile: a 0-land pile carries an EMPTY pending payload — post-fix it
/// projects `None` either way; the first keep still raises the second prompt
/// (the sentinel-intersect arm over the empty pending set).
#[test]
fn choco_zero_land_first_prompt_strips_empty_pending() {
    let mut pause = choco_look_four(0);
    match &pause.runner.state().waiting_for {
        WaitingFor::DigChoice { second_keep, .. } => {
            let pending = second_keep.as_ref().expect("a second keep is pending");
            assert!(
                pending.selectable_cards.is_empty(),
                "no land is pending, got {:?}",
                pending.selectable_cards
            );
        }
        other => panic!("expected the hand-keep DigChoice, got {other:?}"),
    }
    let opp = assert_non_chooser_routes_agree(pause.runner.state());
    match &opp {
        WaitingFor::DigChoice { second_keep, .. } => {
            assert!(
                second_keep.is_none(),
                "the empty pending payload is stripped wholesale"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let taken = pause.looked[0];
    pause
        .runner
        .act(GameAction::SelectCards { cards: vec![taken] })
        .expect("keeping exactly 1 must be accepted");
    match &pause.runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            ..
        } => {
            assert_eq!(cards.len(), 3, "the remainder is the three unkept cards");
            assert_eq!(*keep_count, 0, "sentinel over an empty eligible set");
            assert!(
                selectable_cards.is_empty(),
                "no remainder card is land-selectable"
            );
        }
        other => panic!("expected the land-keep DigChoice, got {other:?}"),
    }
}

/// R3: CR 701.20e + CR 608.2h — the sentinel second count is redacted: after a
/// nonland first keep, 1-land and 3-land remainders project count 3 over 3
/// placeholders with the settled first keep length-public (CR 402.3). Pre-fix
/// the counts showed 1 vs 3.
#[test]
fn choco_second_prompt_shows_public_count_not_eligibility() {
    for lands in [1, 3] {
        let mut pause = choco_look_four(lands);
        // First keep takes a nonland to hand in both piles.
        let taken = pause.nonland_ids[0];
        pause
            .runner
            .act(GameAction::SelectCards { cards: vec![taken] })
            .expect("taking a nonland to hand must be accepted");

        // Reach-guard: the chooser sees the true 1-vs-3 remainder split.
        match &pause.runner.state().waiting_for {
            WaitingFor::DigChoice {
                cards,
                keep_count,
                up_to,
                selectable_cards,
                kept_destination,
                enter_tapped,
                second_keep,
                prior_kept,
                public_keep_count,
                ..
            } => {
                assert_eq!(cards.len(), 3, "the remainder is the three unkept cards");
                assert_eq!(
                    *keep_count, lands,
                    "sentinel keeps every eligible remainder land"
                );
                assert!(*up_to, "any number of lands");
                assert_eq!(*kept_destination, Some(Zone::Battlefield));
                assert!(*enter_tapped, "the land keep enters tapped");
                assert_eq!(
                    *selectable_cards, pause.land_ids,
                    "chooser sees the true {lands}-land remainder"
                );
                assert!(
                    second_keep.is_none(),
                    "the second keep is consumed, not re-pending"
                );
                assert_eq!(*prior_kept, vec![taken], "the settled hand pick rides");
                assert_eq!(*public_keep_count, Some(3), "remainder size carried");
            }
            other => panic!("expected the land-keep DigChoice, got {other:?}"),
        }

        let opp = assert_non_chooser_routes_agree(pause.runner.state());
        match &opp {
            WaitingFor::DigChoice {
                cards,
                keep_count,
                selectable_cards,
                second_keep,
                prior_kept,
                public_keep_count,
                ..
            } => {
                assert_placeholders(cards, 3, "opponent cards");
                assert_eq!(*keep_count, 3, "remainder size, not eligibility");
                assert_placeholders(selectable_cards, 3, "opponent selectables");
                assert!(second_keep.is_none(), "consumed stays consumed");
                assert_placeholders(prior_kept, 1, "opponent prior_kept");
                assert_eq!(*public_keep_count, Some(3));
            }
            other => panic!("expected DigChoice, got {other:?}"),
        }

        // Guard: the chooser keeps all remainder lands; the rest hits the
        // graveyard and landfall drains to Priority-empty.
        let keep = pause.land_ids.clone();
        pause
            .runner
            .act(GameAction::SelectCards { cards: keep })
            .expect("keeping the remainder lands must be accepted");
        pause.runner.advance_until_stack_empty();
        assert_priority_empty(&pause.runner);
        let st = pause.runner.state();
        for id in &pause.land_ids {
            assert_eq!(st.objects[id].zone, Zone::Battlefield);
            assert!(st.objects[id].tapped, "land {id:?} entered tapped");
        }
        for id in &pause.nonland_ids {
            let expected = if *id == taken {
                Zone::Hand
            } else {
                Zone::Graveyard
            };
            assert_eq!(st.objects[id].zone, expected);
        }
        assert_eq!(st.objects[&pause.sentinel].zone, Zone::Library);
        // The single-land pile proves the landfall trigger resolved (3/5 -> 4/5).
        if lands == 1 {
            engine::game::layers::evaluate_layers(pause.runner.state_mut());
            let choco_obj = &pause.runner.state().objects[&pause.choco];
            assert_eq!(
                choco_obj.power(Reader::Outside),
                Some(4),
                "landfall +1/+0 resolved"
            );
            assert_eq!(choco_obj.toughness(Reader::Outside), Some(5));
        }
    }
}

/// R3 cross-fixture identity: the 1-land and 3-land opponent second prompts
/// are byte-identical (counts 1 vs 3 pre-fix).
#[test]
fn choco_second_prompt_opponent_views_agree_across_land_counts() {
    let mut one = choco_look_four(1);
    one.runner
        .act(GameAction::SelectCards {
            cards: vec![one.nonland_ids[0]],
        })
        .expect("taking a nonland to hand must be accepted");
    let mut three = choco_look_four(3);
    three
        .runner
        .act(GameAction::SelectCards {
            cards: vec![three.nonland_ids[0]],
        })
        .expect("taking a nonland to hand must be accepted");
    let opp_one = filter_state_for_viewer(one.runner.state(), P1);
    let opp_three = filter_state_for_viewer(three.runner.state(), P1);
    assert_eq!(
        opp_one.waiting_for, opp_three.waiting_for,
        "CR 701.20e: the remainder land count is private"
    );
}

/// R3 hostile: CR 608.2d + CR 701.20e — a landless remainder is an
/// authoritative keep-0 sentinel prompt that still projects count 3 over 3
/// placeholders; the empty submit mills the remainder and nothing enters.
#[test]
fn choco_landless_remainder_projects_pile_size_and_completes_empty() {
    let mut pause = choco_look_four(0);
    let taken = pause.nonland_ids[0];
    pause
        .runner
        .act(GameAction::SelectCards { cards: vec![taken] })
        .expect("taking a nonland to hand must be accepted");
    match &pause.runner.state().waiting_for {
        WaitingFor::DigChoice {
            keep_count,
            selectable_cards,
            ..
        } => {
            assert_eq!(*keep_count, 0, "sentinel over an empty eligible set");
            assert!(
                selectable_cards.is_empty(),
                "no remainder card is land-selectable"
            );
        }
        other => panic!("expected the land-keep DigChoice, got {other:?}"),
    }
    let opp = assert_non_chooser_routes_agree(pause.runner.state());
    match &opp {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            prior_kept,
            ..
        } => {
            assert_placeholders(cards, 3, "opponent cards");
            assert_eq!(*keep_count, 3, "remainder size, not the keep-0");
            assert_placeholders(selectable_cards, 3, "opponent selectables");
            assert_placeholders(prior_kept, 1, "opponent prior_kept");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    pause
        .runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("the empty submit on an up_to prompt must be accepted");
    pause.runner.advance_until_stack_empty();
    assert_priority_empty(&pause.runner);
    let st = pause.runner.state();
    assert_eq!(st.objects[&taken].zone, Zone::Hand);
    for id in &pause.nonland_ids {
        if *id != taken {
            assert_eq!(st.objects[id].zone, Zone::Graveyard);
        }
    }
    assert_eq!(st.objects[&pause.sentinel].zone, Zone::Library);
    assert!(
        st.battlefield
            .iter()
            .all(|id| *id == pause.choco || !pause.looked.contains(id)),
        "no looked-at card entered the battlefield"
    );
}

/// R4 (anti-over-redaction): CR 701.20a — a public reveal pile projects
/// eligibility intact on BOTH prompts (lengths, printed counts, card faces),
/// with the pending payload blanked-but-present on the first. The reveal
/// markers must survive to the second prompt.
#[test]
fn wakanda_public_pile_projects_eligibility_intact() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Wakanda Forever!", false, WAKANDA_ORACLE);
    builder.with_mana_cost(wakanda_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    let mut looked = Vec::new();
    for index in 0..6 {
        looked.push(add_library_card(
            &mut runner,
            &format!("Look{index}"),
            CoreType::Creature,
        ));
    }
    let sentinel = add_library_card(&mut runner, "Deep Sentinel", CoreType::Creature);
    add_mana(&mut runner, ManaType::Green, 6);

    runner.cast(spell_id).resolve();

    // Public-pile premise: the reveal dig marks every looked-at card.
    for id in &looked {
        assert!(
            runner.state().revealed_cards.contains(id),
            "a reveal dig marks its pile public (CR 701.20a)"
        );
    }

    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            kept_destination,
            second_keep,
            ..
        } => {
            assert_eq!(*cards, looked, "reveal the top six cards");
            assert_eq!(*keep_count, 1);
            assert!(*up_to, "the battlefield keep is optional");
            assert_eq!(*kept_destination, Some(Zone::Battlefield));
            assert_eq!(*selectable_cards, looked, "every permanent is eligible");
            let pending = second_keep.as_ref().expect("a second keep is pending");
            assert_eq!(pending.selectable_cards, looked);
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let opp_first = assert_non_chooser_routes_agree(runner.state());
    match &opp_first {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            second_keep,
            ..
        } => {
            assert_placeholders(cards, 6, "opponent cards");
            assert_eq!(*keep_count, 1, "printed count preserved");
            assert_placeholders(selectable_cards, 6, "opponent selectables");
            let pending = second_keep
                .as_ref()
                .expect("public pending payload is preserved");
            assert_placeholders(&pending.selectable_cards, 6, "opponent pending selectables");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    // Guard: the faces are public through the reveal markers.
    let opp_view = filter_state_for_viewer(runner.state(), P1);
    for (index, id) in looked.iter().enumerate() {
        assert_eq!(
            opp_view.objects[id].name,
            format!("Look{index}"),
            "CR 701.20a: revealed pile card {index} shows its face"
        );
    }

    let to_battlefield = looked[0];
    let to_hand = looked[1];
    runner
        .act(GameAction::SelectCards {
            cards: vec![to_battlefield],
        })
        .expect("keeping one of six must be accepted");

    // The second prompt over the remainder: markers survived the raise.
    for id in looked.iter().filter(|id| **id != to_battlefield) {
        assert!(
            runner.state().revealed_cards.contains(id),
            "reveal markers survive to the second prompt"
        );
    }
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            kept_destination,
            second_keep,
            prior_kept,
            ..
        } => {
            assert_eq!(cards.len(), 5, "the remainder is the five unkept cards");
            assert!(!cards.contains(&to_battlefield));
            assert_eq!(*keep_count, 1);
            assert!(*up_to, "the hand keep is optional");
            assert_eq!(*kept_destination, Some(Zone::Hand));
            assert_eq!(selectable_cards.len(), 5);
            assert!(second_keep.is_none(), "the second keep is consumed");
            assert_eq!(*prior_kept, vec![to_battlefield]);
        }
        other => panic!("expected a second DigChoice, got {other:?}"),
    }
    let opp_second = assert_non_chooser_routes_agree(runner.state());
    match &opp_second {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            second_keep,
            prior_kept,
            ..
        } => {
            assert_placeholders(cards, 5, "opponent cards");
            assert_eq!(*keep_count, 1, "printed count preserved");
            assert_placeholders(selectable_cards, 5, "opponent selectables");
            assert!(second_keep.is_none(), "consumed stays consumed");
            assert_placeholders(prior_kept, 1, "opponent prior_kept");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let opp_view = filter_state_for_viewer(runner.state(), P1);
    for id in looked.iter().filter(|id| **id != to_battlefield) {
        assert_ne!(
            opp_view.objects[id].name, "Hidden Card",
            "CR 701.20a: remainder card {id:?} still shows its face"
        );
    }

    runner
        .act(GameAction::SelectCards {
            cards: vec![to_hand],
        })
        .expect("keeping one of five must be accepted");
    runner.advance_until_stack_empty();
    assert_priority_empty(&runner);

    let st = runner.state();
    assert_eq!(st.objects[&to_battlefield].zone, Zone::Battlefield);
    assert_eq!(st.objects[&to_hand].zone, Zone::Hand);
    for id in looked.iter().filter(|id| **id != to_hand) {
        if *id != to_battlefield {
            assert_eq!(st.objects[id].zone, Zone::Graveyard);
        }
    }
    assert_eq!(st.objects[&sentinel].zone, Zone::Library);
    let counters = st.objects[&to_battlefield]
        .counters(Reader::Outside)
        .clone();
    assert_eq!(
        counters.get(&CounterType::Keyword(KeywordKind::Indestructible)),
        Some(&1),
        "one indestructible counter, got {counters:?}"
    );
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&to_battlefield].has_keyword(&Keyword::Indestructible),
        "the counter grants indestructible"
    );
}

/// R4 hostile: a Gather-the-Pack-shape public pile with 0 eligible cards keeps
/// EMPTY selectables — public knowledge, not redacted into a full pile.
#[test]
fn gather_zero_eligible_public_pile_stays_empty() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The never-revealed card goes in first, then the five untyped cards the
    // creature filter never matches are stacked on top of it.
    let deep = scenario.add_card_to_library_top(P0, "Deep Library Card");
    let mut revealed = Vec::new();
    for index in 0..5 {
        revealed.push(scenario.add_card_to_library_top(P0, &format!("Revealed Card {index}")));
    }
    revealed.reverse();
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Gather the Pack", false, GATHER_THE_PACK);
    builder.with_mana_cost(gather_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Green, 2);

    runner.cast(spell_id).resolve();

    for id in &revealed {
        assert!(
            runner.state().revealed_cards.contains(id),
            "a reveal dig marks its pile public (CR 701.20a)"
        );
    }
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            ..
        } => {
            assert_eq!(*cards, revealed, "reveal the top five cards");
            assert_eq!(*keep_count, 1);
            assert!(*up_to, "the hand keep is optional");
            assert!(
                selectable_cards.is_empty(),
                "no untyped card matches the creature filter"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let opp = assert_non_chooser_routes_agree(runner.state());
    match &opp {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            ..
        } => {
            assert_placeholders(cards, 5, "opponent cards");
            assert_eq!(*keep_count, 1, "printed count preserved");
            assert!(
                selectable_cards.is_empty(),
                "public emptiness stays empty — never expanded to the pile"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    let opp_view = filter_state_for_viewer(runner.state(), P1);
    for id in &revealed {
        assert_ne!(
            opp_view.objects[id].name, "Hidden Card",
            "CR 701.20a: revealed pile card {id:?} shows its face"
        );
    }

    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("the empty submit on an up_to prompt must be accepted");
    runner.advance_until_stack_empty();
    assert_priority_empty(&runner);
    let st = runner.state();
    for id in &revealed {
        assert_eq!(st.objects[id].zone, Zone::Graveyard);
    }
    assert_eq!(st.objects[&deep].zone, Zone::Library);
}

/// R5 (302-card complement identity): CR 701.20e — an unfiltered fixed keep
/// projects structurally identically pre/post fix (full-pile selectables,
/// printed count, no payload); the chooser completes keep-1 with the rest to
/// the graveyard.
#[test]
fn strategic_planning_unfiltered_prompt_projects_identical() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Strategic Planning", false, STRATEGIC_PLANNING);
    builder.with_mana_cost(strategic_planning_cost());
    let spell_id = builder.id();
    let mut runner = scenario.build();

    // Mixed types prove the keep is unfiltered: every card is selectable.
    let land = add_library_card(&mut runner, "LookLand", CoreType::Land);
    let bear_a = add_library_card(&mut runner, "LookBearA", CoreType::Creature);
    let bear_b = add_library_card(&mut runner, "LookBearB", CoreType::Creature);
    let looked = vec![land, bear_a, bear_b];
    let sentinel = add_library_card(&mut runner, "Deep Sentinel", CoreType::Creature);
    add_mana(&mut runner, ManaType::Blue, 2);

    runner.cast(spell_id).resolve();

    for id in &looked {
        assert!(
            !runner.state().revealed_cards.contains(id),
            "Strategic Planning looks privately (CR 701.20e)"
        );
    }
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            kept_destination,
            rest_destination,
            second_keep,
            public_keep_count,
            ..
        } => {
            assert_eq!(*cards, looked, "look at the top three cards");
            assert_eq!(*keep_count, 1);
            assert!(!up_to, "put one of them into your hand: mandatory");
            assert_eq!(*selectable_cards, looked, "the keep is unfiltered");
            assert_eq!(*kept_destination, Some(Zone::Hand));
            assert_eq!(*rest_destination, Some(Zone::Graveyard));
            assert!(second_keep.is_none(), "single keep: no pending payload");
            assert_eq!(*public_keep_count, Some(1));
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    // Identity by construction: full-pile selectables, printed count, no
    // payload — the same values the pre-fix projection carried.
    let opp = assert_non_chooser_routes_agree(runner.state());
    match &opp {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            second_keep,
            public_keep_count,
            ..
        } => {
            assert_placeholders(cards, 3, "opponent cards");
            assert_eq!(*keep_count, 1);
            assert!(!up_to);
            assert_placeholders(selectable_cards, 3, "opponent selectables");
            assert!(second_keep.is_none());
            assert_eq!(*public_keep_count, Some(1));
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }

    // Guard: the chooser completes keep-1 (hand +1, rest graveyard).
    assert!(runner.state().players[0].hand.is_empty());
    runner
        .act(GameAction::SelectCards {
            cards: vec![bear_a],
        })
        .expect("keeping one of three must be accepted");
    runner.advance_until_stack_empty();
    assert_priority_empty(&runner);
    let st = runner.state();
    assert_eq!(
        st.players[0].hand.iter().copied().collect::<Vec<_>>(),
        vec![bear_a],
        "hand grew by exactly the kept card"
    );
    assert_eq!(st.objects[&land].zone, Zone::Graveyard);
    assert_eq!(st.objects[&bear_b].zone, Zone::Graveyard);
    assert_eq!(st.objects[&sentinel].zone, Zone::Library);
}

/// R8: a legacy snapshot whose `DigChoice` JSON lacks `public_keep_count`
/// still decodes (with `None`), and other viewers see the public pile size
/// rather than the authoritative `keep_count`, which an unbounded keep derives
/// from the hidden eligible cards (CR 701.20e). Guard: with-field JSON decodes
/// to `Some`.
#[test]
fn legacy_prompt_without_public_count_projects_the_pile_size() {
    let mut pause = pg_first_prompt(1, 4);
    let auth = pause.runner.state().waiting_for.clone();

    // Strip the field the way a legacy snapshot would lack it.
    let mut value = serde_json::to_value(&auth).expect("prompt must serialize");
    let data = value
        .get_mut("data")
        .expect("WaitingFor is adjacently tagged");
    assert!(
        data.get("public_keep_count").is_some(),
        "carrier present pre-strip"
    );
    data.as_object_mut().unwrap().remove("public_keep_count");
    let legacy: WaitingFor = serde_json::from_value(value).expect("legacy JSON must decode");
    match &legacy {
        WaitingFor::DigChoice {
            public_keep_count, ..
        } => {
            assert_eq!(*public_keep_count, None, "legacy snapshots decode to None");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }

    // Guard: the with-field JSON decodes to `Some`.
    let json = serde_json::to_string(&auth).expect("prompt must serialize");
    assert!(
        json.contains("public_keep_count"),
        "the carrier must be serialized when present"
    );
    let round: WaitingFor = serde_json::from_str(&json).expect("prompt must deserialize");
    match &round {
        WaitingFor::DigChoice {
            public_keep_count, ..
        } => {
            assert_eq!(*public_keep_count, Some(1));
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }

    // The four-card pile's size is projected, not the authoritative count of 1.
    pause.runner.state_mut().waiting_for = legacy;
    let opp = assert_non_chooser_routes_agree(pause.runner.state());
    match &opp {
        WaitingFor::DigChoice {
            keep_count,
            selectable_cards,
            public_keep_count,
            ..
        } => {
            assert_eq!(
                *keep_count, 4,
                "the public pile size, not the eligible count"
            );
            assert_placeholders(selectable_cards, 4, "opponent selectables");
            assert_eq!(*public_keep_count, None, "nothing carried, nothing shown");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
}

/// R-json (telling_time Test 12 precedent): a chooser AND an opponent
/// projection of a PG pause and a Choco pause each survive a JSON round trip
/// with every field — including `public_keep_count: Some` — preserved.
#[test]
fn dig_choice_survives_projection_and_json_round_trip() {
    let pg = pg_first_prompt(1, 4);
    let choco = choco_look_four(2);
    for (name, runner) in [("PG", &pg.runner), ("Choco", &choco.runner)] {
        for (viewer_name, viewer) in [("chooser", P0), ("opponent", P1)] {
            let projected = filter_state_for_viewer(runner.state(), viewer);
            let json =
                serde_json::to_string(&projected.waiting_for).expect("prompt must serialize");
            let restored: WaitingFor =
                serde_json::from_str(&json).expect("prompt must deserialize");
            assert_eq!(
                restored, projected.waiting_for,
                "{name} {viewer_name} projection must round-trip losslessly"
            );
            match &restored {
                WaitingFor::DigChoice {
                    public_keep_count, ..
                } => {
                    assert_eq!(
                        *public_keep_count,
                        Some(1),
                        "{name} {viewer_name}: the carrier survives projection + serde"
                    );
                }
                other => panic!("expected DigChoice, got {other:?}"),
            }
        }
    }
    // The Choco pause carries a pending payload, so its chooser round trip
    // pins payload serde too.
    let chooser = filter_state_for_viewer(choco.runner.state(), P0);
    match &chooser.waiting_for {
        WaitingFor::DigChoice { second_keep, .. } => {
            assert!(
                second_keep.is_some(),
                "the Choco fixture must carry a pending second keep"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
}

/// H4 (hostile): CR 723.4 + CR 723.5 — while P1 controls P0's turn, P1's view
/// of P0's prompt is byte-identical to P0's (real ids); without the latch P1
/// is redacted (the control is R1's own assertion).
#[test]
fn turn_controller_sees_chooser_prompt_unredacted() {
    let mut pause = pg_first_prompt(1, 4);
    // Control: latch-free, P1 sees placeholders.
    let redacted = filter_state_for_viewer(pause.runner.state(), P1);
    match &redacted.waiting_for {
        WaitingFor::DigChoice {
            selectable_cards, ..
        } => {
            assert_placeholders(selectable_cards, 4, "latch-free opponent selectables");
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
    // Latch: P1 controls P0's turn (Emrakul-test pattern).
    {
        let state = pause.runner.state_mut();
        state.active_player = P0;
        state.turn_decision_controller = Some(P1);
    }
    let p0_view = filter_state_for_viewer(pause.runner.state(), P0);
    let p1_view = filter_state_for_viewer(pause.runner.state(), P1);
    assert_eq!(
        p1_view.waiting_for, p0_view.waiting_for,
        "CR 723.4: information visible to the controlled player is visible \
         to the controller"
    );
    match &p1_view.waiting_for {
        WaitingFor::DigChoice {
            cards,
            selectable_cards,
            ..
        } => {
            assert_eq!(*cards, pause.looked, "real pile ids, not placeholders");
            assert_eq!(
                *selectable_cards, pause.land_ids,
                "real eligibility, not placeholders"
            );
        }
        other => panic!("expected DigChoice, got {other:?}"),
    }
}

/// R-compat (choose_card): no printed card lowers to `Effect::ChooseCard` at
/// head — the nearest paper shape is Master of Predicaments (quoted above), a
/// controller choice from an own-zone pile that moves nothing itself. So this
/// is a resolver-level carriage pin through `resolve_ability_chain` (mirroring
/// `test_choose_card_from_graveyard`), not a parse test: the prompt carries
/// `Some(keep_count)` and the opponent projection keeps the pre-fix shape
/// (selectables len == pile len on either branch).
#[test]
fn standing_choose_card_carries_public_count() {
    let mut state = GameState::new_two_player(42);
    let card_a = create_object(
        &mut state,
        CardId(1),
        P0,
        "Card A".to_string(),
        Zone::Graveyard,
    );
    let card_b = create_object(
        &mut state,
        CardId(2),
        P0,
        "Card B".to_string(),
        Zone::Graveyard,
    );
    let source = create_object(
        &mut state,
        CardId(3),
        P0,
        "Fixture Source".to_string(),
        Zone::Battlefield,
    );

    let ability = ResolvedAbility::new(
        Effect::ChooseCard {
            choices: vec!["Graveyard".to_string()],
            target: TargetFilter::Any,
        },
        vec![],
        source,
        P0,
    );
    let mut events: Vec<GameEvent> = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).expect("chain resolves");

    match &state.waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            public_keep_count,
            ..
        } => {
            assert_eq!(cards.len(), 2);
            assert!(cards.contains(&card_a));
            assert!(cards.contains(&card_b));
            assert_eq!(*keep_count, 1);
            assert_eq!(
                *public_keep_count,
                Some(1),
                "every candidate is selectable: the count is already public"
            );
            assert_eq!(selectable_cards.len(), cards.len());
        }
        other => panic!("Expected DigChoice, got {other:?}"),
    }
    let opp = assert_non_chooser_routes_agree(&state);
    match &opp {
        WaitingFor::DigChoice {
            keep_count,
            selectable_cards,
            second_keep,
            ..
        } => {
            assert_eq!(*keep_count, 1);
            assert_placeholders(selectable_cards, 2, "opponent selectables");
            assert!(second_keep.is_none());
        }
        other => panic!("Expected DigChoice, got {other:?}"),
    }
}

/// R-compat (explore): Merfolk Branchwalker is the bare self-explore head
/// (quoted above). Resolver-level carriage pin through
/// `resolve_ability_chain` (mirroring `nonland_explore_setup`), not a parse
/// test: the nonland prompt carries `Some(1)` and the opponent projection is
/// single-card-identical on the private branch.
#[test]
fn standing_explore_carries_public_count() {
    let mut state = GameState::new_two_player(42);
    let explorer = create_object(
        &mut state,
        CardId(1),
        P0,
        "Merfolk Branchwalker".to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&explorer)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Creature);
    let spell = create_object(
        &mut state,
        CardId(2),
        P0,
        "Lightning Bolt".to_string(),
        Zone::Library,
    );
    state
        .objects
        .get_mut(&spell)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Instant);
    let beneath = create_object(
        &mut state,
        CardId(3),
        P0,
        "Island".to_string(),
        Zone::Library,
    );
    state
        .objects
        .get_mut(&beneath)
        .unwrap()
        .card_types
        .core_types
        .push(CoreType::Land);

    let ability = ResolvedAbility::new(Effect::Explore, vec![], explorer, P0);
    let mut events: Vec<GameEvent> = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).expect("chain resolves");

    match &state.waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            public_keep_count,
            ..
        } => {
            assert_eq!(*cards, vec![spell]);
            assert_eq!(*keep_count, 1);
            assert!(*up_to, "the revealed card may go back or to the graveyard");
            assert_eq!(*selectable_cards, vec![spell]);
            assert_eq!(
                *public_keep_count,
                Some(1),
                "the single public card keeps at most one"
            );
        }
        other => panic!("Expected DigChoice, got {other:?}"),
    }
    let opp = assert_non_chooser_routes_agree(&state);
    match &opp {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            second_keep,
            ..
        } => {
            assert_placeholders(cards, 1, "opponent cards");
            assert_eq!(*keep_count, 1);
            assert_placeholders(selectable_cards, 1, "opponent selectables");
            assert!(second_keep.is_none());
        }
        other => panic!("Expected DigChoice, got {other:?}"),
    }
}

/// R-compat (reveal_until): Aurora Awakener is the `ChooseAnyNumber` head
/// (quoted above). Resolver-level carriage pin through
/// `resolve_ability_chain`: the prompt carries `Some(matched.len())` and the
/// opponent projection keeps the public branch unchanged, faces included.
#[test]
fn standing_reveal_until_carries_public_count() {
    let mut state = GameState::new_two_player(42);
    // Library top → bottom: miss, perm A, miss, perm B, sentinel. The loop
    // stops at the 2nd match; the sentinel is never revealed.
    let miss_top = create_object(
        &mut state,
        CardId(1),
        P0,
        "Miss Top".to_string(),
        Zone::Library,
    );
    let perm_a = create_object(
        &mut state,
        CardId(2),
        P0,
        "Perm A".to_string(),
        Zone::Library,
    );
    let miss_mid = create_object(
        &mut state,
        CardId(3),
        P0,
        "Miss Mid".to_string(),
        Zone::Library,
    );
    let perm_b = create_object(
        &mut state,
        CardId(4),
        P0,
        "Perm B".to_string(),
        Zone::Library,
    );
    let sentinel = create_object(
        &mut state,
        CardId(5),
        P0,
        "Deep Sentinel".to_string(),
        Zone::Library,
    );
    for id in [perm_a, perm_b] {
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
    }
    for id in [miss_top, miss_mid, sentinel] {
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Sorcery);
    }
    let source = create_object(
        &mut state,
        CardId(6),
        P0,
        "Fixture Source".to_string(),
        Zone::Battlefield,
    );

    let ability = ResolvedAbility::new(
        Effect::RevealUntil {
            player: TargetFilter::Controller,
            filter: TargetFilter::Typed(TypedFilter::permanent()),
            count: QuantityExpr::Fixed { value: 2 },
            matched_disposition: RevealUntilDisposition::ChooseAnyNumber,
            kept_destination: Zone::Battlefield,
            rest_destination: Zone::Library,
            rest_order: DigRestOrder::Random,
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            kept_optional_to: None,
            enters_under: None,
            kept_destination_if: None,
        },
        vec![],
        source,
        P0,
    );
    let mut events: Vec<GameEvent> = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).expect("chain resolves");

    let revealed = [miss_top, perm_a, miss_mid, perm_b];
    match &state.waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            public_keep_count,
            ..
        } => {
            assert_eq!(cards.len(), 4, "the loop stops at the 2nd match");
            for id in &revealed {
                assert!(cards.contains(id), "revealed pile holds {id:?}");
            }
            assert!(!cards.contains(&sentinel), "the sentinel is never revealed");
            assert_eq!(*keep_count, 2);
            assert!(*up_to, "any number of the matched set");
            assert_eq!(selectable_cards.len(), 2);
            assert!(selectable_cards.contains(&perm_a));
            assert!(selectable_cards.contains(&perm_b));
            assert_eq!(
                *public_keep_count,
                Some(2),
                "the revealed pile is public: the matched count is already public"
            );
        }
        other => panic!("Expected DigChoice, got {other:?}"),
    }
    for id in &revealed {
        assert!(
            state.revealed_cards.contains(id),
            "a reveal-until marks its pile public (CR 701.20a)"
        );
    }
    let opp = assert_non_chooser_routes_agree(&state);
    match &opp {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            selectable_cards,
            second_keep,
            ..
        } => {
            assert_placeholders(cards, 4, "opponent cards");
            assert_eq!(*keep_count, 2, "printed count preserved");
            assert_placeholders(selectable_cards, 2, "opponent selectables");
            assert!(second_keep.is_none());
        }
        other => panic!("Expected DigChoice, got {other:?}"),
    }
    let opp_view = filter_state_for_viewer(&state, P1);
    for id in &revealed {
        assert_ne!(
            opp_view.objects[id].name, "Hidden Card",
            "CR 701.20a: revealed pile card {id:?} shows its face"
        );
    }
}
