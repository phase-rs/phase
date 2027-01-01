//! Issue #8163: a `WasCast` intervening-if reads the TRIGGER EVENT's subject —
//! live while it is still the entrant, its own `ZoneChangeRecord` last known
//! information once it is not (CR 608.2h / CR 113.7a) — and reads the trigger
//! SOURCE only when the event names no subject at all.
//!
//! Before the fix, `TriggerCondition::WasCast` fell through an unguarded `||` to
//! the trigger source whenever the event's subject failed the check. A searched-up
//! Aura has `cast_from_zone == None` (it was PUT, not cast — CR 601.2a), so
//! Light-Paws read its OWN `Some(Hand)` stamp and re-triggered on every Aura it
//! fetched, chain-searching the library dry.
//!
//! REVERT DISCRIMINATORS (three, in different directions):
//!  * `light_paws_cast_aura_fetches_exactly_one_aura` — restore the unguarded
//!    `||` and BOTH staged library Auras reach the battlefield.
//!  * `preston_creates_token_for_reanimated_creature` — the same revert fails in
//!    the OPPOSITE direction (no token at all).
//!  * `feasting_troll_king_etb_still_makes_food_after_removal_in_response` —
//!    guards the OTHER cliff: gating the source fallback on
//!    `event_object_id.is_none()` (the withdrawn round-1 design) makes this
//!    produce ZERO Food tokens, silently breaking all 61 self-referential
//!    `WasCast` cards at the CR 603.4 resolution re-check.

use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, ControllerRef, Effect, TargetFilter, TargetRef, TriggerCondition,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

// ---------------------------------------------------------------------------
// Verbatim Oracle text (data/card-data.json, confirmed in this worktree)
// ---------------------------------------------------------------------------

const LIGHT_PAWS: &str = "Whenever an Aura you control enters, if you cast it, you may search your library for an Aura card with mana value less than or equal to that Aura and with a different name than each Aura you control, put that card onto the battlefield attached to Light-Paws, then shuffle.";

const FEASTING_TROLL_KING: &str = "Vigilance, trample\nWhen this creature enters, if you cast it from your hand, create three Food tokens. (They're artifacts with \"{2}, {T}, Sacrifice this token: You gain 3 life.\")\nSacrifice three Foods: Return this card from your graveyard to the battlefield. Activate only during your turn.";

const PRESTON: &str = "Whenever another nontoken creature you control enters, if it wasn't cast, create a token that's a copy of that creature, except it's a 0/1 white Illusion.\n{1}{W}, Sacrifice five Illusions: Exile target nonland permanent.";

const WILD_PAIR: &str = "Whenever a creature enters, if you cast it from your hand, you may search your library for a creature card with the same total power and toughness, put it onto the battlefield, then shuffle.";

const SEVINNES_RECLAMATION: &str = "Return target permanent card with mana value 3 or less from your graveyard to the battlefield. If this spell was cast from a graveyard, you may copy this spell and may choose a new target for the copy.\nFlashback {4}{W} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

const REANIMATE: &str = "Put target creature card from a graveyard onto the battlefield under your control. You lose life equal to that card's mana value.";

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// CR 303.4f: an Aura entering the battlefield other than by resolving as an
/// Aura spell has its host chosen as it enters.
fn answer_aura_hosts(runner: &mut GameRunner) {
    while let WaitingFor::ReturnAsAuraTarget { legal_targets, .. } =
        runner.state().waiting_for.clone()
    {
        let host = legal_targets
            .first()
            .expect("CR 303.4f offers a host")
            .clone();
        runner
            .act(GameAction::ChooseTarget { target: Some(host) })
            .expect("the chooser answers the CR 303.4f host choice");
    }
}

/// CR 117.3b + CR 608.1: pass priority until the committed SPELL has left the
/// stack — and stop there, BEFORE the ETB trigger it produced resolves.
///
/// `GameRunner::resolve_top` cannot express this window: it breaks only when
/// `stack.len() < initial_stack_len`, and the ETB trigger pushed during the
/// same resolving apply restores the length, so that loop resolves the
/// trigger too. The predicate here is the stack's SHAPE.
fn pass_until_spell_resolves(runner: &mut GameRunner) {
    for _ in 0..8 {
        let spell_on_stack = runner
            .state()
            .stack
            .iter()
            .any(|entry| matches!(entry.kind, StackEntryKind::Spell { .. }));
        if !spell_on_stack {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "CR 117.1: expected a priority window while the spell is on the stack, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority with a spell on the stack is legal");
    }
    panic!("the committed spell never left the stack within 8 priority passes");
}

/// Food tokens on the battlefield. CR 111.1: a token is an object, so it
/// appears in `state.objects` like any permanent.
fn food_tokens(state: &GameState) -> Vec<ObjectId> {
    state
        .objects
        .iter()
        .filter(|(_, o)| {
            o.zone == Zone::Battlefield
                && o.is_token
                && o.card_types.subtypes.iter().any(|s| s == "Food")
        })
        .map(|(id, _)| *id)
        .collect()
}

/// 0/1 white Illusion tokens on the battlefield (Preston's copy tokens).
fn illusion_tokens(state: &GameState) -> Vec<ObjectId> {
    state
        .objects
        .iter()
        .filter(|(_, o)| {
            o.zone == Zone::Battlefield
                && o.is_token
                && o.card_types.subtypes.iter().any(|s| s == "Illusion")
        })
        .map(|(id, _)| *id)
        .collect()
}

fn white_mana(count: usize, id_base: u64) -> Vec<ManaUnit> {
    (0..count)
        .map(|i| ManaUnit::new(ManaType::White, ObjectId(id_base + i as u64), false, vec![]))
        .collect()
}

fn green_mana(count: usize, id_base: u64) -> Vec<ManaUnit> {
    (0..count)
        .map(|i| ManaUnit::new(ManaType::Green, ObjectId(id_base + i as u64), false, vec![]))
        .collect()
}

fn black_mana(count: usize, id_base: u64) -> Vec<ManaUnit> {
    (0..count)
        .map(|i| ManaUnit::new(ManaType::Black, ObjectId(id_base + i as u64), false, vec![]))
        .collect()
}

/// True if any effect in `ability`'s chain (`sub_ability`/`else_ability`) is
/// `Effect::Unimplemented` — a structural guard against a vacuous parse
/// satisfying the runtime rows below (R1/R5) for the wrong reason.
fn ability_chain_has_unimplemented(ability: &AbilityDefinition) -> bool {
    matches!(ability.effect.as_ref(), Effect::Unimplemented { .. })
        || ability
            .sub_ability
            .as_deref()
            .is_some_and(ability_chain_has_unimplemented)
        || ability
            .else_ability
            .as_deref()
            .is_some_and(ability_chain_has_unimplemented)
}

// ---------------------------------------------------------------------------
// R1/R2/R3/R4 — Light-Paws, Emperor's Voice
// ---------------------------------------------------------------------------

struct LightPawsBoard {
    runner: GameRunner,
    light_paws: ObjectId,
    aura_lib_one: ObjectId,
    aura_lib_two: ObjectId,
    /// A fourth, distinctly-named MV-2 Aura pre-staged (and pre-funded) in
    /// hand, uncast. R1 ignores it entirely (an uncast card in hand affects
    /// nothing); R2 casts it afterward to prove the fix does not over-suppress.
    aura_hand_two: ObjectId,
}

/// Casts Light-Paws for real (`cast_from_zone = Some(Hand)`), then casts one
/// MV-2 Aura for real (also from hand) targeting Light-Paws, with two more
/// distinctly-named MV-2 Auras staged in the library — all three MV-2 and
/// distinctly named so that, UNDER THE BUG, the second fetch is legal on both
/// filter axes (`Cmc LE ObjectManaValue{CostPaidObject}` and
/// `DifferentNameFrom`). Resolves through Light-Paws' own optional search.
fn build_and_resolve_light_paws_board() -> LightPawsBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let light_paws = scenario
        .add_creature_to_hand_from_oracle(P0, "Light-Paws, Emperor's Voice", 2, 2, LIGHT_PAWS)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let cast_aura = scenario
        .add_spell_to_hand(P0, "Cast Aura One", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let aura_lib_one = scenario
        .add_spell_to_library_top(P0, "Library Aura One", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let aura_lib_two = scenario
        .add_spell_to_library_top(P0, "Library Aura Two", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let aura_hand_two = scenario
        .add_spell_to_hand(P0, "Cast Aura Three", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    // Enough mana for Light-Paws ({1}{W}), Cast Aura One ({1}{W}), AND the
    // pre-staged fourth Aura ({1}{W}) that only R2 spends.
    scenario.with_mana_pool(P0, white_mana(6, 9_000));

    let mut runner = scenario.build();

    runner.cast(light_paws).resolve();
    runner
        .cast(cast_aura)
        .target_object(light_paws)
        .accept_optional()
        .search_first_legal()
        .resolve();

    LightPawsBoard {
        runner,
        light_paws,
        aura_lib_one,
        aura_lib_two,
        aura_hand_two,
    }
}

/// R1 — PRIMARY: exactly one cast Aura => exactly one fetch. Revert (restore
/// the unguarded `||`) => BOTH staged library Auras reach the battlefield.
#[test]
fn light_paws_cast_aura_fetches_exactly_one_aura() {
    let board = build_and_resolve_light_paws_board();
    let one_on_bf = board.runner.state().objects[&board.aura_lib_one].zone == Zone::Battlefield;
    let two_on_bf = board.runner.state().objects[&board.aura_lib_two].zone == Zone::Battlefield;
    assert_eq!(
        one_on_bf as u8 + two_on_bf as u8,
        1,
        "exactly one library Aura must be fetched, got aura_lib_one on Battlefield={one_on_bf} \
         aura_lib_two on Battlefield={two_on_bf}"
    );
    let fetched = if one_on_bf {
        board.aura_lib_one
    } else {
        board.aura_lib_two
    };
    // R4 — attach guard: the fetch completed, not a no-op masquerading as "one".
    assert_eq!(
        board.runner.state().objects[&fetched].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(
            board.light_paws
        )),
        "CR 701.3: the fetched Aura must attach to Light-Paws"
    );
}

/// R2 — reach-guard for R1: the fix must not over-suppress. A FOURTH,
/// distinctly-named, genuinely cast MV-2 Aura must still fetch the Aura R1
/// left stranded in the library.
#[test]
fn light_paws_second_cast_aura_fetches_the_remaining_aura() {
    let mut board = build_and_resolve_light_paws_board();
    let stranded = if board.runner.state().objects[&board.aura_lib_one].zone == Zone::Library {
        board.aura_lib_one
    } else {
        board.aura_lib_two
    };
    assert_eq!(
        board.runner.state().objects[&stranded].zone,
        Zone::Library,
        "reach-guard: R1's board leaves exactly one library Aura stranded"
    );

    board
        .runner
        .cast(board.aura_hand_two)
        .target_object(board.light_paws)
        .accept_optional()
        .search_first_legal()
        .resolve();

    assert_eq!(
        board.runner.state().objects[&stranded].zone,
        Zone::Battlefield,
        "a genuinely cast Aura must still fetch the previously-stranded library Aura"
    );
}

/// R3 — structural guard against a vacuous parse.
#[test]
fn light_paws_parses_with_no_unimplemented() {
    let parsed = parse_oracle_text(
        LIGHT_PAWS,
        "Light-Paws, Emperor's Voice",
        &[],
        &["Creature".to_string()],
        &[],
    );
    let trigger = parsed
        .triggers
        .first()
        .expect("Light-Paws must parse an ETB trigger");
    assert_eq!(
        trigger.condition,
        Some(TriggerCondition::WasCast {
            zone: None,
            controller: Some(ControllerRef::You),
            owner: None,
        }),
        "Light-Paws' intervening-if (\"if you cast it\") must be caster-scoped WasCast (CR 109.5)"
    );
    assert!(
        trigger.optional,
        "the search must be parsed as optional (\"you may\")"
    );
    let execute = trigger
        .execute
        .as_deref()
        .expect("Light-Paws' trigger must carry an execute ability");
    assert!(
        !ability_chain_has_unimplemented(execute),
        "Light-Paws must parse with zero Effect::Unimplemented in its trigger chain"
    );
}

/// R5 — put-not-cast: an Aura returned from the graveyard (not cast) must not
/// trigger Light-Paws' search, even though `.accept_optional().search_first_legal()`
/// is armed and WOULD fetch if the trigger wrongly fired.
#[test]
fn light_paws_put_aura_does_not_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let light_paws = scenario
        .add_creature_to_hand_from_oracle(P0, "Light-Paws, Emperor's Voice", 2, 2, LIGHT_PAWS)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let graveyard_aura = scenario
        .add_spell_to_graveyard(P0, "Graveyard Aura", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let library_aura = scenario
        .add_spell_to_library_top(P0, "Library Aura", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let sevinnes = scenario
        .add_spell_to_hand_from_oracle(P0, "Sevinne's Reclamation", false, SEVINNES_RECLAMATION)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::White],
        })
        .id();

    scenario.with_mana_pool(P0, white_mana(5, 9_200));

    let mut runner = scenario.build();

    runner.cast(light_paws).resolve();
    runner
        .cast(sevinnes)
        .target_object(graveyard_aura)
        .accept_optional()
        .search_first_legal()
        .resolve();
    answer_aura_hosts(&mut runner);
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&graveyard_aura].zone,
        Zone::Battlefield,
        "reach-guard: Sevinne's Reclamation returned the graveyard Aura"
    );
    assert_eq!(
        runner.state().objects[&library_aura].zone,
        Zone::Library,
        "CR 601.2a: a put (not cast) Aura must not trigger Light-Paws' search"
    );
}

// ---------------------------------------------------------------------------
// R6 — Wild Pair (three-axis: zone + caster + owner)
// ---------------------------------------------------------------------------

/// R6 — three-axis: Wild Pair cast from hand, so its own `Some(Hand)/P0/P0`
/// exactly satisfies `{Hand, You, You}`. Two matching library creatures (same
/// total P/T as each other AND as the genuinely cast creature) let a wrongly
/// re-fetched first library creature's own entry recurse onto the second
/// under the bug (Light-Paws-shaped recursion, driven by Wild Pair's own cast
/// stamp).
#[test]
fn wild_pair_cast_creature_fetches_exactly_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let wild_pair = scenario
        .add_spell_to_hand(P0, "Wild Pair", false)
        .as_enchantment()
        .from_oracle_text(WILD_PAIR)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
        })
        .id();

    let library_one = scenario
        .add_creature_to_hand(P0, "Library Beast One", 2, 2)
        .id();
    let library_two = scenario
        .add_creature_to_hand(P0, "Library Beast Two", 2, 2)
        .id();
    let cast_creature = scenario
        .add_creature_to_hand(P0, "Cast Beast", 2, 2)
        .with_mana_cost(ManaCost::generic(0))
        .id();

    scenario.with_mana_pool(P0, green_mana(6, 9_300));

    let mut runner = scenario.build();
    move_to_zone(
        runner.state_mut(),
        library_one,
        Zone::Library,
        &mut Vec::new(),
    );
    move_to_zone(
        runner.state_mut(),
        library_two,
        Zone::Library,
        &mut Vec::new(),
    );

    runner.cast(wild_pair).resolve();
    runner
        .cast(cast_creature)
        .accept_optional()
        .search_first_legal()
        .resolve();

    let fetched_count = [library_one, library_two]
        .into_iter()
        .filter(|&id| runner.state().objects[&id].zone == Zone::Battlefield)
        .count();
    assert_eq!(
        fetched_count, 1,
        "exactly one matching library creature must be fetched; revert => both"
    );
}

// ---------------------------------------------------------------------------
// R7/R8 — Preston, the Vanisher (opposite polarity)
// ---------------------------------------------------------------------------

/// R7 — opposite polarity, primary discriminator: reanimating (putting, not
/// casting) a creature must satisfy `Not(WasCast)` and create Preston's
/// Illusion copy token. Revert (restore the unguarded `||`) fails in the
/// OPPOSITE direction from Light-Paws: no token at all.
#[test]
fn preston_creates_token_for_reanimated_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let preston = scenario
        .add_creature_to_hand_from_oracle(P0, "Preston, the Vanisher", 2, 5, PRESTON)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let bait = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();

    let reanimate = scenario
        .add_spell_to_hand_from_oracle(P0, "Reanimate", false, REANIMATE)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Black],
        })
        .id();

    let mut pool = white_mana(4, 9_400);
    pool.extend(black_mana(1, 9_450));
    scenario.with_mana_pool(P0, pool);

    let mut runner = scenario.build();

    runner.cast(preston).resolve();
    runner.cast(reanimate).target_object(bait).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&bait].zone,
        Zone::Battlefield,
        "reach-guard: Reanimate put the bait creature onto the battlefield"
    );
    assert_eq!(
        illusion_tokens(runner.state()).len(),
        1,
        "issue #8163, opposite polarity: Not(WasCast) must fire for a put (not cast) creature"
    );
}

/// R8 — reach-guard for R7: a genuinely cast creature must NOT satisfy
/// `Not(WasCast)`, confirming R7's token is a real decision, not an
/// unconditional ETB copy.
#[test]
fn preston_makes_no_token_for_cast_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let preston = scenario
        .add_creature_to_hand_from_oracle(P0, "Preston, the Vanisher", 2, 5, PRESTON)
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::White],
        })
        .id();

    let creature = scenario
        .add_creature_to_hand(P0, "Cast Creature", 2, 2)
        .with_mana_cost(ManaCost::generic(0))
        .id();

    scenario.with_mana_pool(P0, white_mana(4, 9_500));

    let mut runner = scenario.build();

    runner.cast(preston).resolve();
    runner.cast(creature).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Battlefield,
        "reach-guard: the creature was cast and resolved"
    );
    assert!(
        illusion_tokens(runner.state()).is_empty(),
        "paired reach-guard: a genuinely cast creature must not create an Illusion token"
    );
}

// ---------------------------------------------------------------------------
// R9/R10 — Feasting Troll King (LKI regression, Blocker-1 first-class
// deliverable)
// ---------------------------------------------------------------------------

/// R9 — LKI REGRESSION: Feasting Troll King is `SelfRef` with
/// `WasCast{Hand, You, You}`. Cast it, let it resolve and enter, then remove
/// it (through the REAL exit seam) WHILE its own ETB trigger is still on the
/// stack, then let the trigger resolve. CR 608.2h + CR 113.7a: the event
/// record's own last known information must still answer `{Hand, You, You}`,
/// even though the live subject's cast stamps were cleared on exit.
///
/// Round-1's withdrawn design (`event_object_id.is_none() &&`) produces ZERO
/// Food tokens here — this is the regression guard for all 61 self-referential
/// `WasCast` cards at the CR 603.4 resolution re-check.
#[test]
fn feasting_troll_king_etb_still_makes_food_after_removal_in_response() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Staging: real printed stats (7/6) and real cost ({2}{G}{G}{G}{G}).
    let troll = scenario
        .add_creature_to_hand_from_oracle(P0, "Feasting Troll King", 7, 6, FEASTING_TROLL_KING)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Green; 4],
        })
        .id();
    scenario.with_mana_pool(P0, green_mana(6, 9_600));

    let mut runner = scenario.build();

    // (1) CR 601.2i: commit the spell to the stack WITHOUT draining it. The
    //     `CastCommit` borrow of `runner` ends at the semicolon.
    runner.cast(troll).commit();

    // (2) Pass priority until the SPELL leaves the stack — and no further.
    pass_until_spell_resolves(&mut runner);

    // (3) THE WINDOW ASSERTION. Exactly the ETB trigger is on the stack, the
    //     permanent has entered, and nothing has resolved past it.
    {
        let state = runner.state();
        assert_eq!(
            state.stack.len(),
            1,
            "CR 603.3: the ETB trigger was put on the stack the next time a player would \
             receive priority, got {:?}",
            state.stack
        );
        let entry = state.stack.last().expect("one stack entry");
        assert!(
            matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }),
            "the sole stack entry must be the ETB trigger, got {:?}",
            entry.kind
        );
        assert_eq!(
            entry.source_id, troll,
            "the trigger's source is Feasting Troll King"
        );
        assert_eq!(
            state.objects[&troll].zone,
            Zone::Battlefield,
            "CR 608.3: the permanent spell resolved and entered before its trigger resolves"
        );
        assert!(
            food_tokens(state).is_empty(),
            "no Food may exist before the trigger resolves"
        );
    }

    // (4) Removal in response, through the REAL exit seam (pre-move snapshot
    //     zones.rs:1248 -> apply_zone_exit_cleanup :1298 -> reset_for_battlefield_exit,
    //     which clears cast_from_zone / cast_controller on the LIVE object per CR 400.7).
    move_to_zone(runner.state_mut(), troll, Zone::Graveyard, &mut Vec::new());
    assert_eq!(
        runner.state().objects[&troll].cast_from_zone,
        None,
        "CR 400.7: the live object's cast stamp is cleared on battlefield exit — the record \
         LKI is the only remaining authority"
    );

    // (5) Resolve the trigger. CR 603.4 re-checks the intervening-if here.
    runner.advance_until_stack_empty();

    // (6) CR 608.2h + CR 113.7a: the record LKI answers {Hand, You, You}.
    assert_eq!(
        food_tokens(runner.state()).len(),
        3,
        "three Food tokens (CR 113.7a)"
    );
}

/// R10 — reach-guard for R9: a REANIMATED (put, not cast) Feasting Troll King
/// must create ZERO Food tokens, confirming R9's Foods are a real `WasCast`
/// decision, not an unconditional ETB. Reanimate drives the real put through
/// the real pipeline, and the explicit drain guarantees the trigger had its
/// chance to resolve.
#[test]
fn feasting_troll_king_reanimated_makes_no_food() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let troll = scenario
        .add_creature_to_graveyard(P0, "Feasting Troll King", 7, 6)
        .from_oracle_text(FEASTING_TROLL_KING)
        .id();

    let reanimate = scenario
        .add_spell_to_hand_from_oracle(P0, "Reanimate", false, REANIMATE)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Black],
        })
        .id();

    scenario.with_mana_pool(P0, black_mana(1, 9_700));

    let mut runner = scenario.build();

    runner.cast(reanimate).target_object(troll).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&troll].zone,
        Zone::Battlefield,
        "reach-guard: the Troll was actually reanimated"
    );
    assert!(
        food_tokens(runner.state()).is_empty(),
        "put-into-play (not cast) must not create Food tokens"
    );
}

const PACIFISM: &str = "Enchant creature\nEnchanted creature can't attack or block.";
const DEFANG: &str =
    "Enchant creature\nPrevent all damage that would be dealt by enchanted creature.";
const ARREST: &str = "Enchant creature\nEnchanted creature can't attack or block, and its activated abilities can't be activated.";
const WILD_GROWTH: &str =
    "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.";

fn white_cost(generic: u32) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: vec![ManaCostShard::White],
    }
}

fn library_aura(
    scenario: &mut GameScenario,
    name: &str,
    oracle: &str,
    enchant_keyword: &str,
    cost: ManaCost,
) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, name, false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&[enchant_keyword], oracle)
        .with_mana_cost(cost)
        .id()
}

fn light_paws_search_options(runner: &GameRunner) -> &[ObjectId] {
    let WaitingFor::SearchChoice {
        player,
        cards,
        count: 1,
        allows_partial_find: true,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a stated-quality Aura search, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    cards
}

fn assert_light_paws_search_finished(runner: &GameRunner, events: &[GameEvent], shuffles: usize) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id: P0,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            ))
            .count(),
        shuffles,
    );
}

#[test]
fn light_paws_search_completion_and_bound_host_matrix() {
    enum Decision {
        Decline,
        FindNothing,
        FindDefang,
        FindWildGrowth,
    }

    for decision in [
        Decision::Decline,
        Decision::FindNothing,
        Decision::FindDefang,
        Decision::FindWildGrowth,
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let light_paws = scenario
            .add_creature_from_oracle(P0, "Light-Paws, Emperor's Voice", 2, 2, LIGHT_PAWS)
            .with_mana_cost(white_cost(1))
            .id();
        let cast = scenario
            .add_spell_to_hand(P0, "Pacifism", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant:creature"], PACIFISM)
            .with_mana_cost(white_cost(1))
            .id();

        let duplicate = library_aura(
            &mut scenario,
            "Pacifism",
            PACIFISM,
            "Enchant:creature",
            white_cost(1),
        );
        let defang = library_aura(
            &mut scenario,
            "Defang",
            DEFANG,
            "Enchant:creature",
            white_cost(1),
        );
        let arrest = library_aura(
            &mut scenario,
            "Arrest",
            ARREST,
            "Enchant:creature",
            white_cost(2),
        );
        let wild_growth = library_aura(
            &mut scenario,
            "Wild Growth",
            WILD_GROWTH,
            "Enchant:land",
            ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Green],
            },
        );
        let opponent_defang = scenario
            .add_enchantment_from_oracle(P1, "Defang", "")
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant:creature"], DEFANG)
            .with_mana_cost(white_cost(1))
            .id();
        let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        scenario.with_mana_pool(P0, white_mana(2, 9_800));
        let mut runner = scenario.build();
        let _ = attach_to(runner.state_mut(), opponent_defang, bear);
        assert_eq!(
            runner.state().objects[&opponent_defang].attached_to,
            Some(AttachTarget::Object(bear)),
        );

        let cast_outcome = runner
            .cast(cast)
            .target_object(light_paws)
            .commit()
            .stop_at_optional()
            .resolve();
        assert!(matches!(
            cast_outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        assert_eq!(runner.state().objects[&cast].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&cast].attached_to,
            Some(AttachTarget::Object(light_paws))
        );
        let accept = !matches!(decision, Decision::Decline);
        let mut events = cast_outcome.events().to_vec();
        events.extend(
            runner
                .act(GameAction::DecideOptionalEffect { accept })
                .unwrap()
                .events,
        );

        if accept {
            let offered = light_paws_search_options(&runner);
            assert!(
                offered.contains(&defang),
                "opponent's Defang is irrelevant and MV 2 is eligible"
            );
            assert!(offered.contains(&wild_growth));
            assert!(
                !offered.contains(&duplicate),
                "the cast Pacifism excludes another Pacifism"
            );
            assert!(
                !offered.contains(&arrest),
                "MV 3 exceeds the entrant's MV 2"
            );
            assert_eq!(offered.len(), 2, "unexpected Aura choices: {offered:?}");
            let cards = match decision {
                Decision::FindNothing => vec![],
                Decision::FindDefang => vec![defang],
                Decision::FindWildGrowth => vec![wild_growth],
                Decision::Decline => unreachable!(),
            };
            events.extend(
                runner
                    .act(GameAction::SelectCards { cards })
                    .unwrap()
                    .events,
            );
        }

        assert_light_paws_search_finished(&runner, &events, usize::from(accept));
        if matches!(decision, Decision::FindDefang) {
            assert_eq!(runner.state().objects[&defang].zone, Zone::Battlefield);
            assert_eq!(
                runner.state().objects[&defang].attached_to,
                Some(AttachTarget::Object(light_paws))
            );
        } else {
            assert_eq!(runner.state().objects[&defang].zone, Zone::Library);
        }
        // CR 303.4i: the named host exists but Wild Growth cannot enchant it.
        assert_eq!(runner.state().objects[&wild_growth].zone, Zone::Library);
    }
}

#[test]
fn light_paws_reads_entrant_mana_value_after_the_card_returns_face_down() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let light_paws = scenario
        .add_creature_from_oracle(P0, "Light-Paws, Emperor's Voice", 2, 2, LIGHT_PAWS)
        .with_mana_cost(white_cost(1))
        .id();
    let pacifism = scenario
        .add_spell_to_hand(P0, "Pacifism", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant:creature"], PACIFISM)
        .with_mana_cost(white_cost(1))
        .id();
    let defang = library_aura(
        &mut scenario,
        "Defang",
        DEFANG,
        "Enchant:creature",
        white_cost(1),
    );
    let disperse = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disperse",
            true,
            "Return target nonland permanent to its owner's hand.",
        )
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    let scroll = scenario
        .add_artifact_from_oracle(P0, "Scroll of Fate", "{T}: Manifest a card from your hand.")
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let mut mana = white_mana(3, 9_810);
    mana.extend(
        [9_813, 9_814].map(|id| ManaUnit::new(ManaType::Blue, ObjectId(id), false, vec![])),
    );
    scenario.with_mana_pool(P0, mana);
    let mut runner = scenario.build();

    runner.cast(pacifism).target_object(light_paws).commit();
    pass_until_spell_resolves(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    let entrant = &runner.state().objects[&pacifism];
    assert_eq!(entrant.zone, Zone::Battlefield);
    assert_eq!(entrant.attached_to, Some(AttachTarget::Object(light_paws)));
    assert_eq!(entrant.effective_mana_value(), 2);
    let original_incarnation = entrant.incarnation;

    runner.cast(disperse).target_object(pacifism).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&pacifism].zone, Zone::Hand);
    runner
        .act(GameAction::ActivateAbility {
            source_id: scroll,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner.resolve_top();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::ChooseFromZoneChoice { player: P0, cards, .. } if cards.contains(&pacifism)
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![pacifism],
        })
        .unwrap();
    let manifested = &runner.state().objects[&pacifism];
    assert_eq!(manifested.zone, Zone::Battlefield);
    assert!(manifested.face_down);
    assert_ne!(manifested.incarnation, original_incarnation);
    assert_eq!(manifested.effective_mana_value(), 0);

    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_eq!(light_paws_search_options(&runner), &[defang]);
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![defang],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&defang].zone, Zone::Battlefield);
    assert_light_paws_search_finished(&runner, &result.events, 1);
}

#[test]
fn hammerhead_tyrant_uses_the_countered_spells_last_known_mana_value() {
    // Parse this printed card directly so the test exercises the parser change.
    const TYRANT_NAME: &str = concat!("Hammerhead ", "Tyrant");
    const TYRANT: &str = "Flying\nWhenever you cast a spell, return up to one target nonland permanent an opponent controls with mana value less than or equal to that spell's mana value to its owner's hand.";
    const BALLISTA: &str = "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.";

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tyrant = scenario
        .add_creature_from_oracle(P0, TYRANT_NAME, 6, 6, TYRANT)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Blue; 2],
        })
        .id();
    let ballista = scenario
        .add_creature_to_hand_from_oracle(P0, "Walking Ballista", 0, 0, BALLISTA)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::X; 2],
        })
        .id();
    let bears = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let counterspell = scenario
        .add_spell_to_hand_from_oracle(P1, "Counterspell", true, "Counter target spell.")
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue; 2],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        [9_820, 9_821]
            .map(|id| ManaUnit::new(ManaType::Colorless, ObjectId(id), false, vec![]))
            .to_vec(),
    );
    scenario.with_mana_pool(
        P1,
        [9_822, 9_823]
            .map(|id| ManaUnit::new(ManaType::Blue, ObjectId(id), false, vec![]))
            .to_vec(),
    );
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&ballista].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: ballista,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    runner.act(GameAction::ChooseX { value: 1 }).unwrap();

    // CR 202.3e: each X contributes 1 on the stack, so Bears is eligible.
    assert_eq!(runner.state().objects[&ballista].effective_mana_value(), 2);
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Tyrant's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let target = TargetRef::Object(bears);
    assert!(target_slots[selection.current_slot]
        .legal_targets
        .contains(&target));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().stack.back().unwrap().source_id, tyrant);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ) {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1, .. }
    ));
    runner.cast(counterspell).target_object(ballista).commit();
    runner.resolve_top();

    let ballista = &runner.state().objects[&ballista];
    assert_eq!(ballista.zone, Zone::Graveyard);
    assert_eq!(ballista.effective_mana_value(), 0);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack.back().unwrap().source_id, tyrant);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);

    // CR 608.2b + CR 608.2h: the target recheck uses the spell's last known mana value.
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
